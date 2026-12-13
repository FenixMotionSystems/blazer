use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;

use crate::hooks::{AgentHook, HookPostModelTurnResult, HookPreToolUseResult, HookToolContext};
use crate::lsp::registry;
use crate::lsp::{
    build_oracle_call_suggestion, diagnostics_fingerprint, format_lsp_diagnostics_for_oracle,
    Diagnostic, Language,
};

const MUTATING_TOOLS: &[&str] = &[
    "write_file",
    "write",
    "Write",
    "WriteFile",
    "edit_file",
    "edit",
    "Edit",
    "EditFile",
    "notebook_edit",
    "NotebookEdit",
    "move_file",
    "MoveFile",
    "copy_file",
    "CopyFile",
];

pub struct LspDiagnosticsHook {
    workspace_root: PathBuf,
    pub files_touched_this_turn: Mutex<Vec<PathBuf>>,
    consecutive_stuck_turns: AtomicU32,
    last_error_fingerprint: Mutex<Option<u64>>,
    attempt_history: Mutex<Vec<String>>,
    stuck_threshold: u32,
    timeout_ms: u64,
}

impl LspDiagnosticsHook {
    pub fn new(workspace_root: PathBuf, stuck_threshold: u32, timeout_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            workspace_root,
            files_touched_this_turn: Mutex::new(Vec::new()),
            consecutive_stuck_turns: AtomicU32::new(0),
            last_error_fingerprint: Mutex::new(None),
            attempt_history: Mutex::new(Vec::new()),
            stuck_threshold,
            timeout_ms,
        })
    }

    pub fn record_file_if_mutating(&self, tool_name: &str, args: &serde_json::Value) {
        if !MUTATING_TOOLS.contains(&tool_name) {
            return;
        }
        let path_str = args.get("path").and_then(|p| p.as_str()).unwrap_or("");
        if path_str.is_empty() {
            return;
        }
        let path = PathBuf::from(path_str);
        // What the model writes is often relative («src/main.rs»): it belongs to
        // the folder this session works in, which is the only one that can say
        // which file that is. Dropping it (as this did) meant the language
        // server was never told about the edit at all.
        let path = if path.is_absolute() {
            path
        } else {
            self.workspace_root.join(path)
        };
        // Only track files inside the workspace
        if !path.starts_with(&self.workspace_root) {
            return;
        }
        let mut files = self.files_touched_this_turn.lock().unwrap();
        if !files.contains(&path) {
            files.push(path);
        }
    }

    fn collect_errors_for_files(&self, files: &[PathBuf], session_id: &str) -> Vec<Diagnostic> {
        let mut all_errors = Vec::new();
        for path in files {
            let lang = match Language::from_path(path) {
                Some(l) => l,
                None => continue,
            };
            // The session is named so that the registry can close the server
            // when that session ends and nobody else is using it: a turn is
            // not a session, and the agent is rebuilt for every turn.
            let client = match registry::get_or_spawn(session_id, &self.workspace_root, &lang) {
                Some(c) => c,
                None => continue, // LSP binary not in PATH
            };
            // Notify LSP that the file was saved
            let _ = client.did_save(path);
            // Wait for diagnostics
            let diags = client.wait_for_diagnostics(path, self.timeout_ms);
            all_errors.extend(diags);
        }
        all_errors
    }

    fn build_error_reminder(&self, errors: &[Diagnostic]) -> String {
        let mut out = String::from(
            "LSP errors found in files you just edited. Fix these before considering the task done:\n\n"
        );
        for e in errors {
            let code = e.code.as_deref().unwrap_or("error");
            out.push_str(&format!(
                "{}:{}:{} [{}] {}\n",
                e.file, e.line, e.col, code, e.message
            ));
            for line in &e.surrounding_lines {
                out.push_str(&format!("  {}\n", line));
            }
            for note in &e.related {
                out.push_str(&format!("  {}\n", note));
            }
            out.push('\n');
        }
        out
    }

    fn build_stuck_reminder(&self, errors: &[Diagnostic]) -> String {
        let turns = self.consecutive_stuck_turns.load(Ordering::Relaxed);
        let history = self.attempt_history.lock().unwrap().clone();
        let oracle_suggestion = build_oracle_call_suggestion(errors, &history, turns);
        let diag_section = format_lsp_diagnostics_for_oracle(errors);
        format!(
            "LSP errors unchanged after {} consecutive fix attempts.\n\n{}\n\
             You are stuck. Present this to the user and request approval for an oracle_call.\n\
             The oracle has zero session context — the call below is self-contained:\n\n{}",
            turns, diag_section, oracle_suggestion
        )
    }
}

impl AgentHook for LspDiagnosticsHook {
    fn name(&self) -> &str {
        "lsp_diagnostics"
    }

    fn pre_tool_use(&self, context: HookToolContext) -> Result<HookPreToolUseResult> {
        self.record_file_if_mutating(context.name, context.args);
        Ok(HookPreToolUseResult {
            system_reminder: None,
            blocked: None,
        })
    }

    fn post_model_turn(&self, session_id: &str) -> Result<HookPostModelTurnResult> {
        let files: Vec<PathBuf> = {
            let mut guard = self.files_touched_this_turn.lock().unwrap();
            std::mem::take(&mut *guard)
        };

        if files.is_empty() {
            return Ok(HookPostModelTurnResult {
                system_reminder: None,
                force_new_turn: false,
            });
        }

        let errors = self.collect_errors_for_files(&files, session_id);

        if errors.is_empty() {
            self.consecutive_stuck_turns.store(0, Ordering::Relaxed);
            *self.last_error_fingerprint.lock().unwrap() = None;
            self.attempt_history.lock().unwrap().clear();
            return Ok(HookPostModelTurnResult {
                system_reminder: None,
                force_new_turn: false,
            });
        }

        let fingerprint = diagnostics_fingerprint(&errors);
        let prev_fingerprint = *self.last_error_fingerprint.lock().unwrap();
        *self.last_error_fingerprint.lock().unwrap() = Some(fingerprint);

        if prev_fingerprint == Some(fingerprint) {
            // Same errors as last turn — agent is stuck
            let turns = self.consecutive_stuck_turns.fetch_add(1, Ordering::Relaxed) + 1;
            self.attempt_history.lock().unwrap().push(format!(
                "turn {} — same {} error(s)",
                turns,
                errors
                    .iter()
                    .map(|e| e.code.as_deref().unwrap_or("?"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if turns >= self.stuck_threshold {
                // Oracle escalation — don't force turn, let agent present to user
                return Ok(HookPostModelTurnResult {
                    system_reminder: Some(self.build_stuck_reminder(&errors)),
                    force_new_turn: false,
                });
            }
        } else {
            // Different errors — agent made progress, reset counter
            self.consecutive_stuck_turns.store(1, Ordering::Relaxed);
        }

        Ok(HookPostModelTurnResult {
            system_reminder: Some(self.build_error_reminder(&errors)),
            force_new_turn: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::{diagnostics_fingerprint, Diagnostic};

    fn make_diag(file: &str, line: u32, msg: &str) -> Diagnostic {
        Diagnostic {
            file: file.into(),
            line,
            col: 1,
            code: Some("E0001".into()),
            message: msg.into(),
            surrounding_lines: vec![],
            related: vec![],
        }
    }

    #[test]
    fn fingerprint_changes_when_errors_change() {
        let d1 = make_diag("main.rs", 10, "error A");
        let d2 = make_diag("main.rs", 10, "error B");
        assert_ne!(
            diagnostics_fingerprint(&[d1]),
            diagnostics_fingerprint(&[d2])
        );
    }

    #[test]
    fn fingerprint_stable_for_same_errors() {
        let d = make_diag("main.rs", 10, "error A");
        assert_eq!(
            diagnostics_fingerprint(&[d.clone()]),
            diagnostics_fingerprint(&[d])
        );
    }

    #[test]
    fn hook_records_files_from_write_tool() {
        let hook = LspDiagnosticsHook::new(PathBuf::from("/workspace"), 3, 3000);
        hook.record_file_if_mutating(
            "write_file",
            &serde_json::json!({
                "path": "/workspace/src/main.rs"
            }),
        );
        let files = hook.files_touched_this_turn.lock().unwrap();
        assert_eq!(files.len(), 1);
        assert!(files[0].ends_with("main.rs"));
    }

    #[test]
    fn hook_ignores_read_tool() {
        let hook = LspDiagnosticsHook::new(PathBuf::from("/workspace"), 3, 3000);
        hook.record_file_if_mutating(
            "read_file",
            &serde_json::json!({
                "path": "/workspace/src/main.rs"
            }),
        );
        let files = hook.files_touched_this_turn.lock().unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn hook_ignores_files_outside_workspace() {
        let hook = LspDiagnosticsHook::new(PathBuf::from("/workspace"), 3, 3000);
        hook.record_file_if_mutating(
            "write_file",
            &serde_json::json!({
                "path": "/other/project/main.rs"
            }),
        );
        let files = hook.files_touched_this_turn.lock().unwrap();
        assert!(files.is_empty());
    }

    /// The model writes «src/main.rs»; the session's folder is the one that can
    /// say which file that is. Dropping relative paths, as this did, meant the
    /// language server was never told about the edit: no diagnostics at all.
    #[test]
    fn hook_places_a_relative_path_in_the_workspace() {
        let hook = LspDiagnosticsHook::new(PathBuf::from("/workspace"), 3, 3000);
        hook.record_file_if_mutating(
            "write_file",
            &serde_json::json!({ "path": "src/main.rs" }),
        );
        let files = hook.files_touched_this_turn.lock().unwrap();
        assert_eq!(
            files.len(),
            1,
            "a relative path was dropped, so nothing about the edit reached the language server"
        );
        assert_eq!(files[0], PathBuf::from("/workspace/src/main.rs"));
    }
}
