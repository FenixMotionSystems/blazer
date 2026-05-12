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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn snapshot_and_revert_existing_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.txt");
        fs::write(&path, "original content").unwrap();

        let mut store = RewindStore::new();
        store.snapshot_before("tool-1", path.to_str().unwrap());

        // Simulate write
        fs::write(&path, "modified content").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "modified content");

        // Revert
        let reverted = store.revert("tool-1");
        assert_eq!(reverted.len(), 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original content");
    }

    #[test]
    fn snapshot_and_revert_new_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("new_file.txt");
        // File does not exist yet
        assert!(!path.exists());

        let mut store = RewindStore::new();
        store.snapshot_before("tool-2", path.to_str().unwrap());

        // Simulate create
        fs::write(&path, "new content").unwrap();
        assert!(path.exists());

        // Revert should delete it
        let reverted = store.revert("tool-2");
        assert!(!reverted.is_empty());
        assert!(!path.exists(), "file should be deleted on revert");
    }

    #[test]
    fn revert_many_reverses_in_order() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("f.txt");
        fs::write(&path, "v1").unwrap();

        let mut store = RewindStore::new();
        store.snapshot_before("t1", path.to_str().unwrap());
        fs::write(&path, "v2").unwrap();
        store.snapshot_before("t2", path.to_str().unwrap());
        fs::write(&path, "v3").unwrap();

        // Revert t1 and t2 — should get back to v1
        store.revert_many(&["t1".to_string(), "t2".to_string()]);
        assert_eq!(fs::read_to_string(&path).unwrap(), "v1");
    }
}
