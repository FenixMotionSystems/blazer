use anyhow::Result;
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use crate::hooks::{AgentHook, HookPostModelTurnResult, HookPreToolUseResult};
use crate::session::session_state_dir;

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
}

#[derive(Default)]
struct SnapshotDiff {
    added: Vec<String>,
    modified: Vec<String>,
    deleted: Vec<String>,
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

    fn pre_tool_use(
        &self,
        _context: crate::hooks::HookToolContext,
    ) -> Result<HookPreToolUseResult> {
        Ok(HookPreToolUseResult {
            system_reminder: None,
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
        })
    }
}

fn capture_workspace_snapshot(root: &Path) -> Result<WorkspaceSnapshot> {
    let mut files = BTreeMap::new();
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .build();

    for entry in walker {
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
        files.insert(
            relative,
            FileFingerprint {
                len: metadata.len(),
                modified_ms,
            },
        );
    }

    Ok(WorkspaceSnapshot { files })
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
                | ".codex"
                | ".claude"
        )
    })
}

fn diff_snapshots(previous: &WorkspaceSnapshot, current: &WorkspaceSnapshot) -> SnapshotDiff {
    let mut diff = SnapshotDiff::default();

    for (path, fingerprint) in &current.files {
        match previous.files.get(path) {
            None => diff.added.push(path.clone()),
            Some(previous_fp) if previous_fp != fingerprint => diff.modified.push(path.clone()),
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

impl SnapshotDiff {
    fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

fn load_snapshot(path: &Path) -> Result<Option<WorkspaceSnapshot>> {
    if !path.exists() {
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
    fs::write(path, serde_json::to_string_pretty(snapshot)?)?;
    Ok(())
}
