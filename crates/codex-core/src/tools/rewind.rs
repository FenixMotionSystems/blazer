use std::collections::HashMap;

/// In-memory store of file contents before each tool call that writes files.
/// Keyed by `tool_use_id` → Vec of `(file_path, Option<before_content>)`.
/// `None` means the file did not exist before the write (created by the tool).
pub struct RewindStore {
    snapshots: HashMap<String, Vec<(String, Option<String>)>>,
}

impl RewindStore {
    pub fn new() -> Self {
        Self {
            snapshots: HashMap::new(),
        }
    }

    /// Record the current content of `path` before a write tool call.
    /// Call this BEFORE executing WriteFile or EditFile.
    pub fn snapshot_before(&mut self, tool_use_id: &str, path: &str) {
        let before = std::fs::read_to_string(path).ok();
        self.snapshots
            .entry(tool_use_id.to_string())
            .or_default()
            .push((path.to_string(), before));
    }

    /// Revert all files touched by `tool_use_id` to their state before the call.
    /// Returns list of files reverted.
    pub fn revert(&self, tool_use_id: &str) -> Vec<String> {
        let mut reverted = Vec::new();
        if let Some(entries) = self.snapshots.get(tool_use_id) {
            for (path, before) in entries {
                match before {
                    Some(content) => {
                        if std::fs::write(path, content).is_ok() {
                            reverted.push(path.clone());
                        }
                    }
                    None => {
                        if std::fs::remove_file(path).is_ok() {
                            reverted.push(format!("{} (deleted)", path));
                        }
                    }
                }
            }
        }
        reverted
    }

    /// Revert all tool calls with ids in `tool_use_ids` (in reverse order).
    pub fn revert_many(&self, tool_use_ids: &[String]) -> Vec<String> {
        let mut all = Vec::new();
        for id in tool_use_ids.iter().rev() {
            all.extend(self.revert(id));
        }
        all
    }

    /// List all tool_use_ids that have snapshots.
    pub fn tool_ids(&self) -> Vec<String> {
        self.snapshots.keys().cloned().collect()
    }
}
