//! The active workspace's own guide: `WORKSPACE.md`.
//!
//! A runner workspace carries a living how-to (seeded from its profile): what is
//! installed there, how to build and run things, gotchas, a self-improvement log.
//! It is NOT memory (about the user), NOT a skill (a reusable procedure for any
//! workspace) and NOT a project doc (about the user's code). This module is its
//! one door:
//!
//! - the `workspace_guide` tool (`read` / `edit`), which only ever touches the
//!   workspace the session is in right now (there is no path argument);
//! - the "first use" delivery: the first `workspace_exec` of a session (and the
//!   result of a workspace switch) hands the guide to the model, once per
//!   (session, workspace, content).
//!
//! Why the guide rides in a tool RESULT and not in the system prompt: the prompt is
//! the provider's cached prefix, and the guide changes every time the agent edits
//! it. Putting it there would invalidate the cache on each edit; the tail of the
//! conversation costs nothing extra.
//!
//! Why "already shown" is process state keyed by (session, workspace): the agent
//! is rebuilt on every turn, so nothing on it survives, and the executor has no
//! view of the conversation. The map lives for the life of the server process; a
//! restart simply shows the guide once more (a few KB), which is the safe side of
//! the trade — the alternative, never re-showing something the model may no longer
//! have in context, is the failure that matters. The content hash is part of the
//! state, so an edited guide is shown again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use blazer_common::tools::WORKSPACE_GUIDE_SECTIONS;

/// The guide's file name, at the workspace root.
pub const GUIDE_FILE: &str = "WORKSPACE.md";

/// First line of the block that precedes a result. The model reads it as the
/// delimiter; the tests (and anyone grepping a session log) use it as the marker.
pub const GUIDE_HEADER: &str = "Workspace guide (WORKSPACE.md) — read before continuing:";

const GUIDE_FOOTER: &str = "--- end of workspace guide ---";

/// How much of the guide a tool result carries. The seeded guide is ~5 KB; this
/// only bites a guide that has grown a lot, and then the model is told how to
/// get the rest.
const MAX_GUIDE_CHARS_IN_RESULT: usize = 16_000;

/// Hard cap on the file after an edit: a guide is a how-to, not a data store.
const MAX_GUIDE_BYTES: usize = 64 * 1024;

/// Longest single line `append` will write.
const MAX_APPEND_CHARS: usize = 1_000;

// --- Where the guide lives ---------------------------------------------------

/// The active workspace as the manifest names it.
struct Target {
    session_id: String,
    workspace_id: String,
    root: PathBuf,
    base_url: String,
}

fn target(manifest: Option<&str>) -> Result<Target> {
    let Some(runner) = crate::tools::workspace::parse_runner(manifest) else {
        bail!("workspace_guide is only available for a runner-backed workspace");
    };
    let value: Value = serde_json::from_str(manifest.unwrap_or("{}"))?;
    let workspace = value.get("workspace");
    let root = workspace
        .and_then(|w| w.get("root"))
        .and_then(|v| v.as_str())
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("workspace_guide: the manifest has no workspace root"))?;
    let session_id = workspace
        .and_then(|w| w.get("sessionId"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok(Target {
        session_id,
        workspace_id: runner.workspace_id,
        root,
        base_url: runner.base_url,
    })
}

fn guide_path(root: &Path) -> PathBuf {
    root.join(GUIDE_FILE)
}

/// Read the guide from the (volume-shared) workspace root. `Ok(None)` when the
/// file is absent. A symlink is refused: the server process reads and writes this
/// file, and a link planted inside the workspace must not point it elsewhere.
async fn read_guide_file(root: &Path) -> Result<Option<String>> {
    let path = guide_path(root);
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if !meta.file_type().is_file() => {
            bail!("{GUIDE_FILE} is not a regular file; refusing to follow it")
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    }
    let text = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(Some(text))
}

/// Fallback for a server that cannot see the workspace volume (a dev setup with
/// the runner in another container): ask the runner, which owns the file.
async fn read_guide_via_runner(base_url: &str, workspace_id: &str) -> Option<String> {
    let mut req = reqwest::Client::new()
        .get(format!("{base_url}/workspace/{workspace_id}/doc"))
        .timeout(Duration::from_secs(5));
    if let Some(token) = std::env::var("BLAZER_RUNNER_TOKEN")
        .ok()
        .filter(|t| !t.trim().is_empty())
    {
        req = req.bearer_auth(token);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let value: Value = resp.json().await.ok()?;
    value
        .get("doc")
        .and_then(|d| d.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
}

/// The workspace's current guide, best effort (`None` = none to show).
async fn load_doc(target: &Target) -> Option<String> {
    if target.root.is_dir() {
        return match read_guide_file(&target.root).await {
            Ok(doc) => doc.filter(|d| !d.trim().is_empty()),
            Err(e) => {
                tracing::debug!(workspace = %target.workspace_id, "workspace guide unreadable: {e}");
                None
            }
        };
    }
    read_guide_via_runner(&target.base_url, &target.workspace_id).await
}

// --- "Already shown" ---------------------------------------------------------

/// FNV-1a: stable across runs and platforms, unlike `DefaultHasher`, so the hash
/// is something a test (or a log line) can pin.
pub fn doc_hash(doc: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in doc.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn shown() -> &'static Mutex<HashMap<(String, String), u64>> {
    static SHOWN: OnceLock<Mutex<HashMap<(String, String), u64>>> = OnceLock::new();
    SHOWN.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record that the model has `doc` for (session, workspace). Used whenever the
/// model learns the content some other way: it read the guide itself, it wrote
/// the edit, or a workspace switch handed it over.
pub fn mark_shown(session_id: &str, workspace_id: &str, doc: &str) {
    let mut map = shown().lock().unwrap_or_else(|e| e.into_inner());
    // One entry per (session, workspace) ever touched; sessions are not reaped
    // here, so keep the map from growing without bound on a long-lived server.
    // Losing it only means a guide is shown once more.
    if map.len() >= 4096 {
        map.clear();
    }
    map.insert(
        (session_id.to_string(), workspace_id.to_string()),
        doc_hash(doc),
    );
}

/// Should `doc` be handed to the model now? True the first time for this
/// (session, workspace) and again whenever the content changed since; records
/// the answer, so two parallel calls cannot both claim it.
pub fn claim_first_view(session_id: &str, workspace_id: &str, doc: &str) -> bool {
    let hash = doc_hash(doc);
    let mut map = shown().lock().unwrap_or_else(|e| e.into_inner());
    let key = (session_id.to_string(), workspace_id.to_string());
    if map.get(&key) == Some(&hash) {
        return false;
    }
    if map.len() >= 4096 {
        map.clear();
    }
    map.insert(key, hash);
    true
}

// --- Rendering the guide into a result ---------------------------------------

/// The delimited block that precedes a tool result.
pub fn guide_block(doc: &str) -> String {
    let body = doc.trim_end();
    let shown = if body.chars().count() > MAX_GUIDE_CHARS_IN_RESULT {
        let cut = body
            .char_indices()
            .nth(MAX_GUIDE_CHARS_IN_RESULT)
            .map(|(i, _)| i)
            .unwrap_or(body.len());
        format!(
            "{}\n… (guide truncated here; workspace_guide action=read returns all of it)",
            blazer_common::text::truncate_on_boundary(body, cut).trim_end()
        )
    } else {
        body.to_string()
    };
    format!("{GUIDE_HEADER}\n\n{shown}\n\n{GUIDE_FOOTER}\n\n")
}

/// `result` preceded by the guide block.
pub fn prefix_result(doc: &str, result: &str) -> String {
    format!("{}{result}", guide_block(doc))
}

/// The guide block `result` starts with, footer included; `None` when it starts
/// with something else.
pub fn guide_block_of(result: &str) -> Option<&str> {
    if !result.starts_with(GUIDE_HEADER) {
        return None;
    }
    let end = result.find(GUIDE_FOOTER)? + GUIDE_FOOTER.len();
    Some(&result[..end])
}

/// Drop the guide block from `result` when the conversation already carries it.
///
/// The first-use marker lives in this process ([`claim_first_view`]), which is
/// enough while one agent serves the whole conversation. The web chat rebuilds
/// its agent every turn — and a restart, or a second server process, starts the
/// map from nothing — so the same 5 KB guide rode in three results of one
/// session on 06-12 (lote 148). The history is the one place that always knows
/// whether the model has it: if the exact block is already there, sending it
/// again adds nothing and costs the cached prefix a repeat.
pub fn strip_repeated_guide(
    result: String,
    history_carries_it: impl FnOnce(&str) -> bool,
) -> String {
    let Some(block) = guide_block_of(&result) else {
        return result;
    };
    if !history_carries_it(block) {
        return result;
    }
    result[block.len()..].trim_start_matches('\n').to_string()
}

/// The first-use delivery: `result` unchanged unless this (session, workspace)
/// has not been shown the workspace's current guide yet, in which case the guide
/// goes first. Never fails a tool call — a guide that cannot be read is simply
/// not shown.
pub async fn with_first_use_guide(manifest: Option<&str>, result: String) -> String {
    let Ok(target) = target(manifest) else {
        return result;
    };
    let Some(doc) = load_doc(&target).await else {
        return result;
    };
    if claim_first_view(&target.session_id, &target.workspace_id, &doc) {
        prefix_result(&doc, &result)
    } else {
        result
    }
}

/// The guide block for the workspace in `manifest`, recorded as shown. For the
/// result of a workspace switch, which hands the new workspace's guide over
/// immediately. `None` when that workspace has no guide.
pub async fn take_guide_block(manifest: Option<&str>) -> Option<String> {
    let target = target(manifest).ok()?;
    let doc = load_doc(&target).await?;
    mark_shown(&target.session_id, &target.workspace_id, &doc);
    Some(guide_block(&doc))
}

// --- Editing -----------------------------------------------------------------

/// Map what the model wrote for `section` to one of the three real headings.
/// Lenient on case and on the obvious short forms, strict about everything else:
/// a note filed under a heading that does not exist is worse than an error.
pub fn resolve_section(input: &str) -> Result<&'static str> {
    let wanted = input.trim().to_lowercase();
    if wanted.is_empty() {
        bail!(
            "section is required with append; one of: {}",
            sections_list()
        );
    }
    for name in WORKSPACE_GUIDE_SECTIONS {
        if name.to_lowercase() == wanted {
            return Ok(name);
        }
    }
    let [here, known, log] = WORKSPACE_GUIDE_SECTIONS;
    if wanted.contains("here") {
        Ok(here)
    } else if wanted.contains("known") || wanted.contains("gotcha") || wanted.contains("issue") {
        Ok(known)
    } else if wanted.contains("improvement") || wanted == "log" {
        Ok(log)
    } else {
        bail!("unknown section '{input}'; use one of: {}", sections_list())
    }
}

fn sections_list() -> String {
    WORKSPACE_GUIDE_SECTIONS
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A placeholder bullet the runner seeds (`- _(none yet)_`, `- _(empty)_`, …).
fn is_placeholder(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("- _(") && t.ends_with(")_")
}

fn is_heading(line: &str, heading: &str) -> bool {
    line.starts_with("## ") && line[3..].trim().eq_ignore_ascii_case(heading)
}

/// One line of text for a bullet: single line, no leading list marker.
fn clean_note(text: &str) -> Result<String> {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let one_line = one_line
        .trim_start_matches(['-', '*', '•'])
        .trim()
        .to_string();
    if one_line.is_empty() {
        bail!("append is empty");
    }
    if one_line.chars().count() > MAX_APPEND_CHARS {
        bail!(
            "append is longer than {MAX_APPEND_CHARS} characters; keep each note to one line, or restructure the guide with old_string/new_string"
        );
    }
    Ok(one_line)
}

/// Add `- <date>: <note>` under `heading`.
///
/// Placement: the seeded placeholder is replaced by the first real note; later
/// notes follow the last bullet of the section; a section with neither gets the
/// bullet after its prose; a heading the guide lost (a hand edit) is re-created at
/// the end rather than the note being dropped.
pub fn append_to_section(doc: &str, heading: &str, note: &str, date: &str) -> Result<String> {
    let line = format!("- {date}: {}", clean_note(note)?);
    let mut lines: Vec<String> = doc.lines().map(str::to_string).collect();

    let Some(h) = lines.iter().position(|l| is_heading(l, heading)) else {
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("## {heading}"));
        lines.push(String::new());
        lines.push(line);
        return Ok(lines.join("\n") + "\n");
    };

    let end = (h + 1..lines.len())
        .find(|&i| lines[i].starts_with("## "))
        .unwrap_or(lines.len());

    // 1. The seeded placeholder gives way to the first real note.
    if let Some(p) = (h + 1..end).find(|&i| is_placeholder(&lines[i])) {
        lines[p] = line;
        // Any further placeholders in this section go too.
        let mut i = end;
        while i > p + 1 {
            i -= 1;
            if is_placeholder(&lines[i]) {
                lines.remove(i);
            }
        }
        return Ok(lines.join("\n") + "\n");
    }

    // 2. After the last bullet (and its continuation lines).
    if let Some(last_bullet) = (h + 1..end)
        .rev()
        .find(|&i| lines[i].trim_start().starts_with("- "))
    {
        let mut at = last_bullet + 1;
        while at < end
            && !lines[at].trim().is_empty()
            && !lines[at].trim_start().starts_with("- ")
            && !lines[at].starts_with('>')
        {
            at += 1;
        }
        lines.insert(at, line);
        return Ok(lines.join("\n") + "\n");
    }

    // 3. No bullets: after the section's prose, before any closing quote/rule.
    let after_prose = (h + 1..end)
        .rev()
        .find(|&i| {
            let t = lines[i].trim();
            !t.is_empty() && !t.starts_with('>') && t != "---"
        })
        .map(|i| i + 1)
        .unwrap_or(h + 1);
    lines.insert(after_prose, line);
    lines.insert(after_prose, String::new());
    Ok(lines.join("\n") + "\n")
}

/// Apply an `edit` request to the current guide and return the new text.
/// Pure (date injected) so every shape of request is testable without a workspace.
pub fn apply_edit(current: Option<&str>, args: &Value, date: &str) -> Result<String> {
    let text = |key: &str| args.get(key).and_then(|v| v.as_str());
    let has_old = args.get("old_string").is_some();
    let has_append = args.get("append").is_some();

    let updated = match (has_old, has_append) {
        (true, true) => bail!("use either old_string/new_string or append+section, not both"),
        (false, false) => {
            bail!(
                "edit needs old_string+new_string (exact replace) or append+section (a dated line)"
            )
        }
        (true, false) => {
            let old = text("old_string").unwrap_or("");
            if old.is_empty() {
                bail!("old_string is empty; give the exact text to replace");
            }
            let Some(new) = text("new_string") else {
                bail!("old_string needs new_string (use an empty string to delete the text)");
            };
            let Some(doc) = current else {
                bail!("there is no {GUIDE_FILE} yet; create it with append+section");
            };
            match doc.matches(old).count() {
                0 => bail!(
                    "old_string was not found in {GUIDE_FILE}; read it with action=read and copy the text exactly"
                ),
                1 => doc.replacen(old, new, 1),
                n => bail!(
                    "old_string appears {n} times in {GUIDE_FILE}; include more surrounding text so it matches once"
                ),
            }
        }
        (false, true) => {
            let section = resolve_section(text("section").unwrap_or(""))?;
            append_to_section(
                current.unwrap_or(""),
                section,
                text("append").unwrap_or(""),
                date,
            )?
        }
    };

    if current == Some(updated.as_str()) {
        bail!("that edit leaves {GUIDE_FILE} unchanged");
    }
    if updated.len() > MAX_GUIDE_BYTES {
        bail!(
            "{GUIDE_FILE} would grow past {} KB; a guide is a short how-to — trim it first",
            MAX_GUIDE_BYTES / 1024
        );
    }
    Ok(updated)
}

/// Write via a temp file and a rename, so a crash (or the runner reading at that
/// moment) never sees half a guide.
async fn write_guide_file(root: &Path, text: &str) -> Result<()> {
    let path = guide_path(root);
    let tmp = root.join(".WORKSPACE.md.tmp");
    tokio::fs::write(&tmp, text)
        .await
        .with_context(|| format!("writing {}", tmp.display()))?;
    if let Err(e) = tokio::fs::rename(&tmp, &path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e).with_context(|| format!("replacing {}", path.display()));
    }
    Ok(())
}

// --- The tool ----------------------------------------------------------------

/// `workspace_guide`: `read` returns the active workspace's guide, `edit` changes
/// it. The workspace is whichever one the manifest names — there is deliberately
/// no way to point it elsewhere.
pub async fn execute(args: &Value, manifest: Option<&str>) -> Result<String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("read");
    let target = target(manifest)?;

    match action {
        "read" => {
            let Some(doc) = load_doc(&target).await else {
                return Ok(format!(
                    "This workspace has no {GUIDE_FILE} yet. Start one with workspace_guide action=edit, section=\"What's here\", append=\"…\"."
                ));
            };
            mark_shown(&target.session_id, &target.workspace_id, &doc);
            Ok(doc)
        }
        "edit" => {
            if !target.root.is_dir() {
                bail!(
                    "cannot edit {GUIDE_FILE}: this server does not see the workspace's files, so only action=read works here"
                );
            }
            let current = read_guide_file(&target.root).await?;
            let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
            let updated = apply_edit(current.as_deref(), args, &date)?;
            write_guide_file(&target.root, &updated).await?;
            // The model wrote this text; showing it back as a "new" guide on the
            // next workspace_exec would only repeat what it just said.
            mark_shown(&target.session_id, &target.workspace_id, &updated);
            Ok(format!(
                "Updated {GUIDE_FILE} ({} bytes). It belongs to this workspace only; it is delivered again whenever it changes and a new session opens it.",
                updated.len()
            ))
        }
        other => bail!("unknown workspace_guide action '{other}'; use read or edit"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The guide as the runner seeds it (shape of `Profile::guidance_markdown`).
    const SEEDED: &str = "# Workspace: Compile\n\nCompile native code.\n\n---\n## What's here\n\n_Maintained by the agent._ Record what this workspace already contains.\n\n- _(nothing recorded yet — fill this in as you set things up)_\n\n## Known issues / gotchas\n\n_Maintained by the agent._ Things that bit you.\n\n- _(none yet)_\n\n## Self-improvement log\n\n_Maintained by the agent._ Append a dated line.\n\n- _(empty)_\n\n> **This file is the workspace's skill.** Treat it like a `SKILL.md`.\n";

    fn manifest(root: &Path, session: &str, workspace: &str) -> String {
        json!({
            "workspace": {
                "root": root,
                "sessionId": session,
                "runner": { "baseUrl": "http://127.0.0.1:1", "workspaceId": workspace }
            }
        })
        .to_string()
    }

    fn workspace_with_guide(doc: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(GUIDE_FILE), doc).unwrap();
        dir
    }

    // --- append_to_section ---

    #[test]
    fn first_note_replaces_the_seeded_placeholder() {
        let out = append_to_section(
            SEEDED,
            "Known issues / gotchas",
            "cmake missing: uv tool install cmake",
            "2026-10-22",
        )
        .unwrap();
        assert!(out.contains(
            "## Known issues / gotchas\n\n_Maintained by the agent._ Things that bit you.\n\n- 2026-10-22: cmake missing: uv tool install cmake\n\n## Self-improvement log"
        ));
        assert!(!out.contains("- _(none yet)_"));
        // The other sections keep their placeholders.
        assert!(out.contains("- _(empty)_"));
        assert!(out.contains("- _(nothing recorded yet"));
    }

    #[test]
    fn later_notes_follow_the_last_bullet() {
        let once =
            append_to_section(SEEDED, "What's here", "repo/foo cloned", "2026-10-22").unwrap();
        let twice =
            append_to_section(&once, "What's here", "venv in scratch/.venv", "2026-10-23").unwrap();
        let a = twice.find("- 2026-10-22: repo/foo cloned").unwrap();
        let b = twice.find("- 2026-10-23: venv in scratch/.venv").unwrap();
        let next_heading = twice.find("## Known issues").unwrap();
        assert!(a < b && b < next_heading, "{twice}");
    }

    #[test]
    fn the_log_section_keeps_its_closing_quote_after_the_notes() {
        let out = append_to_section(
            SEEDED,
            "Self-improvement log",
            "ninja is faster",
            "2026-10-22",
        )
        .unwrap();
        let note = out.find("- 2026-10-22: ninja is faster").unwrap();
        let quote = out
            .find("> **This file is the workspace's skill.**")
            .unwrap();
        assert!(note < quote, "{out}");
    }

    #[test]
    fn a_missing_heading_is_recreated_not_dropped() {
        let out = append_to_section(
            "# Workspace\n\nhello\n",
            "Self-improvement log",
            "x",
            "2026-10-22",
        )
        .unwrap();
        assert!(
            out.ends_with("## Self-improvement log\n\n- 2026-10-22: x\n"),
            "{out}"
        );
    }

    #[test]
    fn a_multiline_note_becomes_one_clean_bullet() {
        let out = append_to_section(
            SEEDED,
            "What's here",
            "- line one\n  line two",
            "2026-10-22",
        )
        .unwrap();
        assert!(out.contains("- 2026-10-22: line one line two\n"), "{out}");
        assert!(append_to_section(SEEDED, "What's here", "   ", "2026-10-22").is_err());
    }

    #[test]
    fn section_names_are_forgiving_but_closed() {
        assert_eq!(resolve_section("what's here").unwrap(), "What's here");
        assert_eq!(
            resolve_section("Known issues").unwrap(),
            "Known issues / gotchas"
        );
        assert_eq!(
            resolve_section("gotchas").unwrap(),
            "Known issues / gotchas"
        );
        assert_eq!(resolve_section("log").unwrap(), "Self-improvement log");
        let err = resolve_section("secrets").unwrap_err().to_string();
        assert!(err.contains("What's here"), "{err}");
        assert!(resolve_section("").is_err());
    }

    // --- apply_edit ---

    #[test]
    fn replace_needs_exactly_one_match() {
        let doc = "alpha\nbeta\nbeta\n";
        let ok = apply_edit(
            Some(doc),
            &json!({"old_string": "alpha", "new_string": "ALPHA"}),
            "d",
        )
        .unwrap();
        assert_eq!(ok, "ALPHA\nbeta\nbeta\n");
        let many = apply_edit(
            Some(doc),
            &json!({"old_string": "beta", "new_string": "x"}),
            "d",
        )
        .unwrap_err()
        .to_string();
        assert!(many.contains("2 times"), "{many}");
        let none = apply_edit(
            Some(doc),
            &json!({"old_string": "gamma", "new_string": "x"}),
            "d",
        )
        .unwrap_err()
        .to_string();
        assert!(none.contains("not found"), "{none}");
        // Deleting is a replace with an empty string.
        let del = apply_edit(
            Some(doc),
            &json!({"old_string": "alpha\n", "new_string": ""}),
            "d",
        )
        .unwrap();
        assert_eq!(del, "beta\nbeta\n");
    }

    #[test]
    fn edit_rejects_ambiguous_empty_and_noop_requests() {
        let doc = "alpha\n";
        for bad in [
            json!({}),
            json!({"old_string": "alpha"}),
            json!({"old_string": "", "new_string": "x"}),
            json!({"old_string": "alpha", "new_string": "x", "append": "y", "section": "log"}),
            json!({"append": "y"}),
            json!({"old_string": "alpha", "new_string": "alpha"}),
        ] {
            assert!(
                apply_edit(Some(doc), &bad, "d").is_err(),
                "{bad} should be refused"
            );
        }
        // Replacing in a guide that does not exist is an error; appending creates it.
        assert!(apply_edit(None, &json!({"old_string": "a", "new_string": "b"}), "d").is_err());
        let created = apply_edit(
            None,
            &json!({"append": "first", "section": "What's here"}),
            "2026-10-22",
        )
        .unwrap();
        assert!(
            created.contains("## What's here\n\n- 2026-10-22: first"),
            "{created}"
        );
    }

    #[test]
    fn edit_refuses_to_grow_the_guide_past_the_cap() {
        let big = "x".repeat(MAX_GUIDE_BYTES + 1);
        let err = apply_edit(
            Some("a"),
            &json!({"old_string": "a", "new_string": big}),
            "d",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("grow past"), "{err}");
    }

    // --- the tool, against a real directory ---

    #[tokio::test]
    async fn read_returns_the_guide_and_says_so_when_there_is_none() {
        let dir = workspace_with_guide(SEEDED);
        let m = manifest(dir.path(), "s-read", "ws-read");
        let out = execute(&json!({"action": "read"}), Some(&m)).await.unwrap();
        assert_eq!(out, SEEDED);

        let empty = tempfile::tempdir().unwrap();
        let m = manifest(empty.path(), "s-read", "ws-read-none");
        let out = execute(&json!({"action": "read"}), Some(&m)).await.unwrap();
        assert!(out.contains("no WORKSPACE.md yet"), "{out}");
    }

    #[tokio::test]
    async fn edit_replaces_and_appends_on_disk_for_this_workspace_only() {
        let mine = workspace_with_guide("alpha\n\n## Known issues / gotchas\n\n- _(none yet)_\n");
        let other = workspace_with_guide("alpha\n");
        let m = manifest(mine.path(), "s-edit", "ws-mine");

        let out = execute(
            &json!({"action": "edit", "old_string": "alpha", "new_string": "beta"}),
            Some(&m),
        )
        .await
        .unwrap();
        assert!(out.contains("Updated WORKSPACE.md"), "{out}");
        execute(
            &json!({"action": "edit", "section": "Known issues / gotchas", "append": "needs --flag"}),
            Some(&m),
        )
        .await
        .unwrap();

        let disk = std::fs::read_to_string(mine.path().join(GUIDE_FILE)).unwrap();
        assert!(disk.starts_with("beta\n"), "{disk}");
        let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
        assert!(disk.contains(&format!("- {date}: needs --flag")), "{disk}");
        // No temp file left behind, and the other workspace is untouched.
        assert!(!mine.path().join(".WORKSPACE.md.tmp").exists());
        assert_eq!(
            std::fs::read_to_string(other.path().join(GUIDE_FILE)).unwrap(),
            "alpha\n"
        );
    }

    #[tokio::test]
    async fn a_failed_edit_leaves_the_file_alone() {
        let dir = workspace_with_guide("alpha\n");
        let m = manifest(dir.path(), "s-fail", "ws-fail");
        let err = execute(
            &json!({"action": "edit", "old_string": "nope", "new_string": "x"}),
            Some(&m),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("not found"), "{err}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(GUIDE_FILE)).unwrap(),
            "alpha\n"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlinked_guide_is_refused_and_unknown_actions_error() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(outside.path(), "secret").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join(GUIDE_FILE)).unwrap();
        let m = manifest(dir.path(), "s-link", "ws-link");
        // Reading through the link is refused: the doc is simply not shown.
        assert!(with_first_use_guide(Some(&m), "RESULT".into()).await == "RESULT");
        assert!(execute(
            &json!({"action": "edit", "append": "x", "section": "log"}),
            Some(&m)
        )
        .await
        .is_err());
        assert!(execute(&json!({"action": "burn"}), Some(&m)).await.is_err());
        // Not a runner workspace: no guide to act on.
        assert!(execute(&json!({"action": "read"}), None).await.is_err());
    }

    // --- first-use delivery ---

    #[tokio::test]
    async fn the_guide_is_shown_once_then_again_only_after_it_changes() {
        let dir = workspace_with_guide("GUIDE v1\n");
        let m = manifest(dir.path(), "s-once", "ws-once");

        let first = with_first_use_guide(Some(&m), "{\"status\":\"ok\"}".into()).await;
        assert!(first.starts_with(GUIDE_HEADER), "{first}");
        assert!(first.contains("GUIDE v1"));
        assert!(
            first.ends_with("{\"status\":\"ok\"}"),
            "the normal result follows the guide"
        );

        let second = with_first_use_guide(Some(&m), "RESULT".into()).await;
        assert_eq!(second, "RESULT", "already shown in this session");

        std::fs::write(dir.path().join(GUIDE_FILE), "GUIDE v2\n").unwrap();
        let third = with_first_use_guide(Some(&m), "RESULT".into()).await;
        assert!(
            third.contains("GUIDE v2") && third.ends_with("RESULT"),
            "{third}"
        );
        assert_eq!(
            with_first_use_guide(Some(&m), "RESULT".into()).await,
            "RESULT"
        );
    }

    #[tokio::test]
    async fn another_workspace_or_session_gets_its_own_first_view() {
        let a = workspace_with_guide("SAME DOC\n");
        let b = workspace_with_guide("SAME DOC\n");
        let in_a = manifest(a.path(), "s-multi", "ws-a");
        let in_b = manifest(b.path(), "s-multi", "ws-b");
        let other_session = manifest(a.path(), "s-multi-2", "ws-a");

        assert!(with_first_use_guide(Some(&in_a), "R".into())
            .await
            .starts_with(GUIDE_HEADER));
        // Same text, different workspace id: shown again — it is a different workspace.
        assert!(with_first_use_guide(Some(&in_b), "R".into())
            .await
            .starts_with(GUIDE_HEADER));
        // Same workspace, different session: that session has not seen it.
        assert!(with_first_use_guide(Some(&other_session), "R".into())
            .await
            .starts_with(GUIDE_HEADER));
        // And each is quiet afterwards.
        assert_eq!(with_first_use_guide(Some(&in_a), "R".into()).await, "R");
        assert_eq!(with_first_use_guide(Some(&in_b), "R".into()).await, "R");
    }

    #[tokio::test]
    async fn reading_or_editing_the_guide_counts_as_having_seen_it() {
        let dir = workspace_with_guide("alpha\n");
        let m = manifest(dir.path(), "s-seen", "ws-seen");
        execute(
            &json!({"action": "edit", "old_string": "alpha", "new_string": "beta"}),
            Some(&m),
        )
        .await
        .unwrap();
        // The model wrote it; no need to hand it back on the next workspace_exec.
        assert_eq!(with_first_use_guide(Some(&m), "R".into()).await, "R");

        let dir2 = workspace_with_guide("gamma\n");
        let m2 = manifest(dir2.path(), "s-seen", "ws-seen-2");
        execute(&json!({"action": "read"}), Some(&m2))
            .await
            .unwrap();
        assert_eq!(with_first_use_guide(Some(&m2), "R".into()).await, "R");
    }

    #[tokio::test]
    async fn a_workspace_without_a_guide_or_without_a_runner_adds_nothing() {
        let empty = tempfile::tempdir().unwrap();
        let m = manifest(empty.path(), "s-none", "ws-none");
        assert_eq!(with_first_use_guide(Some(&m), "R".into()).await, "R");
        assert_eq!(with_first_use_guide(None, "R".into()).await, "R");
        assert_eq!(with_first_use_guide(Some("{}"), "R".into()).await, "R");
    }

    #[tokio::test]
    async fn take_guide_block_hands_over_and_marks_the_new_workspace() {
        let dir = workspace_with_guide("NEW WS GUIDE\n");
        let m = manifest(dir.path(), "s-switch", "ws-switch");
        let block = take_guide_block(Some(&m)).await.expect("has a guide");
        assert!(block.starts_with(GUIDE_HEADER) && block.contains("NEW WS GUIDE"));
        // The switch result carried it, so the first workspace_exec does not repeat it.
        assert_eq!(with_first_use_guide(Some(&m), "R".into()).await, "R");
    }

    /// 06-12: the guide rode in three `workspace_exec` results of one session,
    /// 5 KB each. The in-process marker cannot see a rebuilt agent or a
    /// restarted server; the history can, and that is what this decides on.
    #[test]
    fn a_guide_the_conversation_already_carries_is_not_pasted_again() {
        let doc = "# Workspace: Docs & PDF\n\nwhat is installed\n";
        let result = prefix_result(doc, "{\"status\":\"ok\"}");
        let block = guide_block(doc);

        // The conversation has it (an earlier result carries the same block).
        let history = vec![format!("[Tool: workspace_exec]\n{block}")];
        let second = strip_repeated_guide(result.clone(), |candidate| {
            history.iter().any(|message| message.contains(candidate))
        });
        assert!(!second.contains(GUIDE_HEADER), "{second}");
        assert!(second.starts_with('{'), "the result survives whole: {second}");

        // The conversation does not have it: the block stays.
        let first = strip_repeated_guide(result.clone(), |_| false);
        assert_eq!(first, result);

        // A guide that changed is different text, so it is not "already there".
        let other = guide_block("# Workspace: Docs & PDF\n\nsomething else\n");
        let changed = strip_repeated_guide(result, |candidate| candidate == other);
        assert!(changed.starts_with(GUIDE_HEADER), "{changed}");

        // A result that carries no guide is left alone.
        assert_eq!(
            strip_repeated_guide("plain".to_string(), |_| true),
            "plain"
        );
    }

    #[test]
    fn a_huge_guide_is_cut_in_the_result_with_a_pointer_to_the_rest() {
        let doc = "line\n".repeat(MAX_GUIDE_CHARS_IN_RESULT);
        let block = guide_block(&doc);
        assert!(block.contains("guide truncated"), "tail pointer present");
        assert!(block.len() < doc.len());
        assert!(block.starts_with(GUIDE_HEADER) && block.trim_end().ends_with(GUIDE_FOOTER));
    }

    #[test]
    fn the_hash_is_stable() {
        assert_eq!(doc_hash(""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(doc_hash("a"), doc_hash("b"));
        assert_eq!(doc_hash("same"), doc_hash("same"));
    }
}
