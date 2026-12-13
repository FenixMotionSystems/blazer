use anyhow::Result;
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use crate::diff::{compute_diff, diff_stats, DiffChange};
use crate::hooks::{AgentHook, HookPostModelTurnResult, HookPreToolUseResult};
use crate::session::session_state_dir;

const MAX_TEXT_SNAPSHOT_BYTES: u64 = 64 * 1024;
const MAX_TEXT_EXCERPT_CHARS: usize = 6000;
const MAX_DIFF_HINTS: usize = 3;
const MAX_DIFF_LINES_PER_HINT: usize = 8;

// Hard caps so a snapshot from an unbounded root (running blazer from $HOME or /)
// can't balloon RAM: the change-detector reads a text excerpt of every file, so an
// uncapped walk over a huge tree grows to GBs. Cap the file count and the total
// excerpt bytes.
const MAX_SNAPSHOT_FILES: usize = 8_000;
const MAX_SNAPSHOT_EXCERPT_BYTES: usize = 24 * 1024 * 1024; // ~24 MB of excerpts total
const MAX_SNAPSHOT_DEPTH: usize = 24;

pub struct WorkspaceChangeHook {
    snapshot_path: PathBuf,
    state: Mutex<WorkspaceChangeHookState>,
}

#[derive(Default)]
struct WorkspaceChangeHookState {
    workspace_dir: Option<PathBuf>,
    baseline: Option<WorkspaceSnapshot>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WorkspaceSnapshot {
    files: BTreeMap<String, FileFingerprint>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified_ms: u128,
    #[serde(default)]
    text_excerpt: Option<String>,
    #[serde(default)]
    excerpt_complete: bool,
}

#[derive(Default)]
struct SnapshotDiff {
    added: Vec<String>,
    modified: Vec<String>,
    deleted: Vec<String>,
    diff_hints: Vec<DiffHint>,
}

struct DiffHint {
    summary: String,
    lines: Vec<String>,
}

impl WorkspaceChangeHook {
    pub fn new(session_store_dir: impl Into<PathBuf>, session_id: impl Into<String>) -> Self {
        let session_store_dir = session_store_dir.into();
        let session_id = session_id.into();
        let snapshot_path =
            session_state_dir(&session_store_dir, &session_id).join("workspace_snapshot.json");
        let baseline = load_snapshot(&snapshot_path).ok().flatten();
        Self {
            snapshot_path,
            state: Mutex::new(WorkspaceChangeHookState {
                workspace_dir: None,
                baseline,
            }),
        }
    }

    fn refresh_workspace_dir(&self, workspace_dir: Option<&Path>) -> Option<PathBuf> {
        let mut state = self
            .state
            .lock()
            .expect("workspace change hook mutex poisoned");
        if let Some(dir) = workspace_dir {
            let path = dir.to_path_buf();
            if state.workspace_dir.as_ref() != Some(&path) {
                state.workspace_dir = Some(path.clone());
            }
        }
        state.workspace_dir.clone()
    }

    fn detect_changes(&self, workspace_dir: Option<&Path>) -> Result<Option<String>> {
        let workspace_dir = match self.refresh_workspace_dir(workspace_dir) {
            Some(dir) => dir,
            None => return Ok(None),
        };

        let current = capture_workspace_snapshot(&workspace_dir)?;
        let mut state = self
            .state
            .lock()
            .expect("workspace change hook mutex poisoned");
        let maybe_baseline = state.baseline.clone();
        state.baseline = Some(current.clone());
        persist_snapshot(&self.snapshot_path, &current)?;

        let Some(previous) = maybe_baseline else {
            return Ok(None);
        };

        let diff = diff_snapshots(&previous, &current);
        if diff.is_empty() {
            return Ok(None);
        }

        Ok(Some(format_workspace_change_reminder(diff)))
    }

    fn mark_workspace_as_known(&self) -> Result<()> {
        let workspace_dir = {
            let state = self
                .state
                .lock()
                .expect("workspace change hook mutex poisoned");
            state.workspace_dir.clone()
        };

        let Some(workspace_dir) = workspace_dir else {
            return Ok(());
        };

        let current = capture_workspace_snapshot(&workspace_dir)?;
        let mut state = self
            .state
            .lock()
            .expect("workspace change hook mutex poisoned");
        state.baseline = Some(current.clone());
        persist_snapshot(&self.snapshot_path, &current)?;
        Ok(())
    }

    fn tool_mutates_workspace(tool_name: &str) -> bool {
        matches!(
            tool_name,
            "write_file"
                | "write"
                | "Write"
                | "WriteFile"
                | "edit_file"
                | "edit"
                | "Edit"
                | "EditFile"
                | "notebook_edit"
                | "NotebookEdit"
                | "move_file"
                | "mv"
                | "rename"
                | "MoveFile"
                | "copy_file"
                | "cp"
                | "CopyFile"
                | "bash"
                | "shell"
                | "Bash"
                | "terminal"
                | "git"
                | "Git"
        )
    }
}

impl AgentHook for WorkspaceChangeHook {
    fn name(&self) -> &str {
        "workspace_change"
    }

    fn pre_turn(&self, workspace_dir: Option<&Path>) -> Result<Option<String>> {
        self.detect_changes(workspace_dir)
    }

    fn pre_turn_is_event(&self) -> bool {
        true
    }

    fn pre_tool_use(
        &self,
        _context: crate::hooks::HookToolContext,
    ) -> Result<HookPreToolUseResult> {
        Ok(HookPreToolUseResult {
            system_reminder: None,
            blocked: None,
        })
    }

    fn post_tool_use(&self, tool_name: &str, _success: bool, _output: &str) -> Result<()> {
        if Self::tool_mutates_workspace(tool_name) {
            self.mark_workspace_as_known()?;
        }
        Ok(())
    }

    fn post_model_turn(&self, _session_id: &str) -> Result<HookPostModelTurnResult> {
        Ok(HookPostModelTurnResult {
            system_reminder: self.detect_changes(None)?,
            force_new_turn: false,
        })
    }
}

fn capture_workspace_snapshot(root: &Path) -> Result<WorkspaceSnapshot> {
    let mut files = BTreeMap::new();

    // A coding workspace must be a bounded project tree. Running blazer from $HOME or
    // / would otherwise walk — and read an excerpt of — the entire filesystem, which
    // is the source of the multi-GB RAM growth. Skip the snapshot for such roots.
    if is_unbounded_root(root) {
        return Ok(WorkspaceSnapshot { files });
    }

    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .max_depth(Some(MAX_SNAPSHOT_DEPTH))
        .build();

    let mut excerpt_bytes: usize = 0;

    for entry in walker {
        // Hard cap: stop once enough files or excerpt bytes are indexed. Bounds memory
        // regardless of tree size (the leak fix).
        if files.len() >= MAX_SNAPSHOT_FILES || excerpt_bytes >= MAX_SNAPSHOT_EXCERPT_BYTES {
            break;
        }

        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };

        let path = entry.path();
        if !entry
            .file_type()
            .map(|kind| kind.is_file())
            .unwrap_or(false)
        {
            continue;
        }
        if should_skip_path(root, path) {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let relative = match path.strip_prefix(root) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let modified_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis())
            .unwrap_or(0);
        let (text_excerpt, excerpt_complete) = read_text_excerpt(path, metadata.len());
        excerpt_bytes += text_excerpt.as_ref().map_or(0, |s| s.len());
        files.insert(
            relative,
            FileFingerprint {
                len: metadata.len(),
                modified_ms,
                text_excerpt,
                excerpt_complete,
            },
        );
    }

    Ok(WorkspaceSnapshot { files })
}

/// Detect roots that aren't a real project workspace (the filesystem root or the
/// user's home dir), where a full recursive snapshot would be catastrophic.
fn is_unbounded_root(root: &Path) -> bool {
    if root == Path::new("/") {
        return true;
    }
    // The person's real home on purpose: walking *their* folder recursively is
    // the catastrophe this avoids, and it is their folder whatever the barrier
    // says about Blazer's own.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    matches!(home, Some(h) if h == root)
}

fn should_skip_path(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    relative.components().any(|component| {
        let name = component.as_os_str().to_string_lossy();
        matches!(
            name.as_ref(),
            ".git"
                | "target"
                | "node_modules"
                | ".svelte-kit"
                | "dist"
                | "build"
                | ".next"
                | ".cache"
                | ".blazer"
                | ".claude"
        )
    })
}

/// Detect a real content change. A size or mtime difference is decisive. When
/// both match, we only trust an excerpt difference if BOTH fingerprints carry one
/// — a baseline loaded from disk has no excerpt (they are no longer persisted),
/// so comparing against it must fall back to len+mtime and never false-positive
/// every file on the first turn after a resume.
fn fingerprint_changed(previous: &FileFingerprint, current: &FileFingerprint) -> bool {
    if previous.len != current.len || previous.modified_ms != current.modified_ms {
        return true;
    }
    match (
        previous.text_excerpt.as_deref(),
        current.text_excerpt.as_deref(),
    ) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

fn diff_snapshots(previous: &WorkspaceSnapshot, current: &WorkspaceSnapshot) -> SnapshotDiff {
    let mut diff = SnapshotDiff::default();

    for (path, fingerprint) in &current.files {
        match previous.files.get(path) {
            None => diff.added.push(path.clone()),
            Some(previous_fp) if fingerprint_changed(previous_fp, fingerprint) => {
                diff.modified.push(path.clone());
                if diff.diff_hints.len() < MAX_DIFF_HINTS {
                    if let Some(hint) = build_diff_hint(path, previous_fp, fingerprint) {
                        diff.diff_hints.push(hint);
                    }
                }
            }
            _ => {}
        }
    }

    for path in previous.files.keys() {
        if !current.files.contains_key(path) {
            diff.deleted.push(path.clone());
        }
    }

    diff
}

fn format_workspace_change_reminder(diff: SnapshotDiff) -> String {
    let mut out = String::from("<workspace_changes>\n");
    out.push_str(
        "External workspace changes were detected since the last acknowledged model turn.\n",
    );
    append_paths(&mut out, "Modified", &diff.modified);
    append_paths(&mut out, "Added", &diff.added);
    append_paths(&mut out, "Deleted", &diff.deleted);
    append_diff_hints(&mut out, &diff.diff_hints);
    out.push_str("Adjust your reasoning to the updated workspace before acting again.\n");
    out.push_str("</workspace_changes>");
    out
}

fn append_paths(out: &mut String, label: &str, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    out.push_str("- ");
    out.push_str(label);
    out.push_str(": ");

    let limit = 8usize;
    let shown = paths.iter().take(limit).cloned().collect::<Vec<_>>();
    out.push_str(&shown.join(", "));
    if paths.len() > limit {
        out.push_str(&format!(" (+{} more)", paths.len() - limit));
    }
    out.push('\n');
}

fn append_diff_hints(out: &mut String, hints: &[DiffHint]) {
    if hints.is_empty() {
        return;
    }

    out.push_str("- Diff hints:\n");
    for hint in hints {
        out.push_str("  • ");
        out.push_str(&hint.summary);
        out.push('\n');
        for line in &hint.lines {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn read_text_excerpt(path: &Path, len: u64) -> (Option<String>, bool) {
    if len == 0 {
        return (Some(String::new()), true);
    }
    if len > MAX_TEXT_SNAPSHOT_BYTES {
        return (None, false);
    }

    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(_) => return (None, false),
    };
    if bytes.contains(&0) {
        return (None, false);
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return (None, false),
    };

    let mut excerpt = String::new();
    let mut chars = text.chars();
    let mut count = 0usize;
    while count < MAX_TEXT_EXCERPT_CHARS {
        let Some(ch) = chars.next() else {
            return (Some(excerpt), true);
        };
        excerpt.push(ch);
        count += 1;
    }

    if chars.next().is_some() {
        (Some(excerpt), false)
    } else {
        (Some(excerpt), true)
    }
}

fn build_diff_hint(
    path: &str,
    previous: &FileFingerprint,
    current: &FileFingerprint,
) -> Option<DiffHint> {
    let old = previous.text_excerpt.as_deref()?;
    let new = current.text_excerpt.as_deref()?;
    if old == new {
        return None;
    }

    let diff = compute_diff(old, new);
    let stats = diff_stats(&diff);
    if stats.total_changes() == 0 {
        return None;
    }

    let mut lines = Vec::new();
    // Only the first hunk is surfaced as a hint (the rest is summarised by stats).
    if let Some(hunk) = diff.hunks.first() {
        lines.push(format!("@@ -{} +{} @@", hunk.old_start, hunk.new_start));
        let mut emitted = 0usize;
        for change in &hunk.changes {
            if emitted >= MAX_DIFF_LINES_PER_HINT {
                break;
            }
            match change {
                DiffChange::Equal(line) => {
                    let trimmed = trim_diff_line(line);
                    if !trimmed.is_empty() {
                        lines.push(format!(" {}", trimmed));
                        emitted += 1;
                    }
                }
                DiffChange::Insert(line) => {
                    let trimmed = trim_diff_line(line);
                    if !trimmed.is_empty() {
                        lines.push(format!("+{}", trimmed));
                        emitted += 1;
                    }
                }
                DiffChange::Delete(line) => {
                    let trimmed = trim_diff_line(line);
                    if !trimmed.is_empty() {
                        lines.push(format!("-{}", trimmed));
                        emitted += 1;
                    }
                }
            }
        }
    }

    if lines.is_empty() {
        return None;
    }

    let excerpt_note = if previous.excerpt_complete && current.excerpt_complete {
        "texto"
    } else {
        "extracto de texto"
    };
    let summary = format!(
        "{path}: +{} / -{} líneas en {}",
        stats.insertions, stats.deletions, excerpt_note
    );

    Some(DiffHint { summary, lines })
}

fn trim_diff_line(line: &str) -> String {
    line.trim_end_matches('\n')
        .trim_end_matches('\r')
        .to_string()
}

impl SnapshotDiff {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

/// A current-format snapshot (len+mtime only) is at most ~1 MB even for the
/// 8000-file cap. Older builds stored full file excerpts, ballooning it to tens
/// of MB (860 MB observed). Anything above this is a stale pre-fix giant.
const STALE_SNAPSHOT_MAX_BYTES: u64 = 4 * 1024 * 1024;

fn load_snapshot(path: &Path) -> Result<Option<WorkspaceSnapshot>> {
    if !path.exists() {
        return Ok(None);
    }
    // Auto-heal pre-fix giants: drop them (freeing the disk they hogged) and
    // start from a fresh baseline instead of parsing — and re-persisting — a
    // multi-MB excerpt blob. Self-cleans the server and other machines on resume.
    if fs::metadata(path).map(|meta| meta.len()).unwrap_or(0) > STALE_SNAPSHOT_MAX_BYTES {
        let _ = fs::remove_file(path);
        return Ok(None);
    }
    let content = fs::read_to_string(path)?;
    let snapshot = serde_json::from_str(&content)?;
    Ok(Some(snapshot))
}

fn persist_snapshot(path: &Path, snapshot: &WorkspaceSnapshot) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Persist ONLY the change-detection fingerprint (len + mtime). Text excerpts
    // are kept in memory for in-session diff hints but NEVER written to disk: they
    // ballooned each snapshot to ~24 MB (multi-GB across sessions) and stored file
    // contents — including secrets like API keys — in plaintext. On reload the
    // baseline carries no excerpt, so detection falls back to len+mtime
    // (see `fingerprint_changed`).
    let stripped = WorkspaceSnapshot {
        files: snapshot
            .files
            .iter()
            .map(|(path, fp)| {
                (
                    path.clone(),
                    FileFingerprint {
                        len: fp.len,
                        modified_ms: fp.modified_ms,
                        text_excerpt: None,
                        excerpt_complete: false,
                    },
                )
            })
            .collect(),
    };
    fs::write(path, serde_json::to_string_pretty(&stripped)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(text: &str, complete: bool) -> FileFingerprint {
        FileFingerprint {
            len: text.len() as u64,
            modified_ms: 1,
            text_excerpt: Some(text.to_string()),
            excerpt_complete: complete,
        }
    }

    #[test]
    fn reminder_includes_compact_diff_hints_for_modified_text_files() {
        let previous = WorkspaceSnapshot {
            files: BTreeMap::from([(
                "src/main.rs".into(),
                fp("fn main() {\n    println!(\"old\");\n}\n", true),
            )]),
        };
        let current = WorkspaceSnapshot {
            files: BTreeMap::from([(
                "src/main.rs".into(),
                fp("fn main() {\n    println!(\"new\");\n}\n", true),
            )]),
        };

        let diff = diff_snapshots(&previous, &current);
        let reminder = format_workspace_change_reminder(diff);
        assert!(reminder.contains("- Modified: src/main.rs"));
        assert!(reminder.contains("- Diff hints:"));
        assert!(reminder.contains("src/main.rs: +1 / -1 líneas"));
        assert!(reminder.contains("-    println!(\"old\");"));
        assert!(reminder.contains("+    println!(\"new\");"));
    }

    #[test]
    fn persisted_snapshot_drops_excerpts_and_survives_reload_without_false_positives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace_snapshot.json");
        let snap = WorkspaceSnapshot {
            files: BTreeMap::from([("app/.env".into(), fp("SECRET_KEY=super-secret\n", true))]),
        };
        persist_snapshot(&path, &snap).unwrap();

        // Secrets (and excerpts at large) must never reach disk.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("SECRET_KEY=super-secret"),
            "file contents must not be persisted: {raw}"
        );
        assert!(raw.contains("\"len\""), "the len/mtime fingerprint is kept");

        // Reload → baseline has no excerpt. Diffing the SAME live snapshot against
        // it must report NO changes (no false-positive storm on session resume).
        let reloaded = load_snapshot(&path).unwrap().unwrap();
        let diff = diff_snapshots(&reloaded, &snap);
        assert!(
            diff.is_empty(),
            "reload must not flag unchanged files, got modified={:?}",
            diff.modified
        );
    }

    #[test]
    fn load_snapshot_auto_heals_pre_fix_giants() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace_snapshot.json");
        // A stale pre-fix giant (would be tens of MB in the wild).
        std::fs::write(&path, vec![b' '; (STALE_SNAPSHOT_MAX_BYTES + 1) as usize]).unwrap();
        assert!(
            load_snapshot(&path).unwrap().is_none(),
            "an oversized stale snapshot must be ignored"
        );
        assert!(!path.exists(), "and deleted to reclaim its disk");
    }

    #[test]
    fn reminder_skips_diff_hints_for_non_text_changes() {
        let previous = WorkspaceSnapshot {
            files: BTreeMap::from([(
                "image.bin".into(),
                FileFingerprint {
                    len: 8,
                    modified_ms: 1,
                    text_excerpt: None,
                    excerpt_complete: false,
                },
            )]),
        };
        let current = WorkspaceSnapshot {
            files: BTreeMap::from([(
                "image.bin".into(),
                FileFingerprint {
                    len: 12,
                    modified_ms: 2,
                    text_excerpt: None,
                    excerpt_complete: false,
                },
            )]),
        };

        let diff = diff_snapshots(&previous, &current);
        let reminder = format_workspace_change_reminder(diff);
        assert!(reminder.contains("- Modified: image.bin"));
        assert!(!reminder.contains("- Diff hints:"));
    }
}
