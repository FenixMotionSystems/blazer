use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// =============================================================================
// Todo Item Types
// =============================================================================

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Done,
}

impl fmt::Display for TodoStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::InProgress => write!(f, "in_progress"),
            Self::Done => write!(f, "done"),
        }
    }
}

impl TodoStatus {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.to_lowercase().replace('-', "_").as_str() {
            "pending" | "not_started" => Some(Self::Pending),
            "in_progress" | "started" | "working" => Some(Self::InProgress),
            "done" | "completed" | "finished" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TodoPriority {
    High,
    Medium,
    Low,
}

impl fmt::Display for TodoPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::High => write!(f, "HIGH"),
            Self::Medium => write!(f, "MED"),
            Self::Low => write!(f, "LOW"),
        }
    }
}

impl TodoPriority {
    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "high" | "h" | "1" => Some(Self::High),
            "medium" | "med" | "m" | "2" => Some(Self::Medium),
            "low" | "l" | "3" => Some(Self::Low),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: u32,
    pub title: String,
    pub status: TodoStatus,
    pub priority: TodoPriority,
    pub created_at: u64,
    pub completed_at: Option<u64>,
}

// =============================================================================
// TodoList — In-memory state with CRUD operations
// =============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TodoList {
    items: Vec<TodoItem>,
    next_id: u32,
}

impl TodoList {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }

    /// Get current unix timestamp in seconds.
    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    // -------------------------------------------------------------------------
    // CRUD Operations
    // -------------------------------------------------------------------------

    /// Create a new todo item and return a reference to it.
    pub fn create(&mut self, title: String, priority: TodoPriority) -> &TodoItem {
        let item = TodoItem {
            id: self.next_id,
            title,
            status: TodoStatus::Pending,
            priority,
            created_at: Self::now(),
            completed_at: None,
        };
        self.next_id += 1;
        self.items.push(item);
        self.items.last().unwrap()
    }

    /// Edit an existing item. Only provided fields are updated.
    pub fn edit(
        &mut self,
        id: u32,
        title: Option<String>,
        priority: Option<TodoPriority>,
        status: Option<TodoStatus>,
    ) -> Result<&TodoItem, String> {
        let item = self
            .items
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("Todo item #{} not found", id))?;

        if let Some(t) = title {
            item.title = t;
        }
        if let Some(p) = priority {
            item.priority = p;
        }
        if let Some(s) = status {
            // If transitioning to Done, record completion time
            if s == TodoStatus::Done && item.status != TodoStatus::Done {
                item.completed_at = Some(Self::now());
            }
            // If un-completing, clear completion time
            if s != TodoStatus::Done && item.status == TodoStatus::Done {
                item.completed_at = None;
            }
            item.status = s;
        }

        // Re-borrow to satisfy the borrow checker
        Ok(self.items.iter().find(|i| i.id == id).unwrap())
    }

    /// Delete items by ID. Returns the list of IDs that were actually deleted.
    pub fn delete(&mut self, ids: &[u32]) -> Result<Vec<u32>, String> {
        let mut deleted = Vec::new();
        let mut not_found = Vec::new();

        for &id in ids {
            if self.items.iter().any(|i| i.id == id) {
                deleted.push(id);
            } else {
                not_found.push(id);
            }
        }

        if !not_found.is_empty() {
            return Err(format!(
                "Todo item(s) not found: {}",
                not_found
                    .iter()
                    .map(|id| format!("#{}", id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        self.items.retain(|i| !ids.contains(&i.id));
        Ok(deleted)
    }

    /// Mark items as completed. Returns the list of IDs that were completed.
    pub fn complete(&mut self, ids: &[u32]) -> Result<Vec<u32>, String> {
        let mut completed = Vec::new();
        let mut not_found = Vec::new();

        for &id in ids {
            if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                if item.status != TodoStatus::Done {
                    item.status = TodoStatus::Done;
                    item.completed_at = Some(Self::now());
                }
                completed.push(id);
            } else {
                not_found.push(id);
            }
        }

        if !not_found.is_empty() {
            return Err(format!(
                "Todo item(s) not found: {}",
                not_found
                    .iter()
                    .map(|id| format!("#{}", id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        Ok(completed)
    }

    /// Reorder items according to the given ID order.
    /// All current item IDs must appear exactly once in the order list.
    pub fn reorder(&mut self, order: &[u32]) -> Result<(), String> {
        let current_ids: Vec<u32> = self.items.iter().map(|i| i.id).collect();

        // Check that order contains the same set of IDs
        let mut order_sorted = order.to_vec();
        order_sorted.sort();
        order_sorted.dedup();
        let mut current_sorted = current_ids.clone();
        current_sorted.sort();

        if order_sorted != current_sorted {
            let missing: Vec<u32> = current_sorted
                .iter()
                .filter(|id| !order_sorted.contains(id))
                .copied()
                .collect();
            let extra: Vec<u32> = order_sorted
                .iter()
                .filter(|id| !current_sorted.contains(id))
                .copied()
                .collect();

            let mut msg = String::from("Reorder mismatch:");
            if !missing.is_empty() {
                msg.push_str(&format!(
                    " missing IDs: {}",
                    missing
                        .iter()
                        .map(|id| format!("#{}", id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !extra.is_empty() {
                msg.push_str(&format!(
                    " unknown IDs: {}",
                    extra
                        .iter()
                        .map(|id| format!("#{}", id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            return Err(msg);
        }

        // Build new ordering
        let mut reordered = Vec::with_capacity(self.items.len());
        for &id in order {
            if let Some(pos) = self.items.iter().position(|i| i.id == id) {
                reordered.push(self.items[pos].clone());
            }
        }
        self.items = reordered;
        Ok(())
    }

    /// Read the current list of items.
    pub fn read(&self) -> &[TodoItem] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn load_from_path(path: &Path) -> anyhow::Result<Self> {
        if !path.exists() {
            return Ok(Self::new());
        }

        let raw = std::fs::read_to_string(path)?;
        let list = serde_json::from_str::<Self>(&raw).unwrap_or_else(|_| Self::new());
        Ok(list)
    }

    pub fn save_to_path(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let serialized = serde_json::to_string_pretty(self)?;
        // Atomic write (tmp + rename): a crash or full disk mid-write must not
        // leave a truncated todos.json — this is work state, not regenerable.
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serialized)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn render_for_humans(&self) -> String {
        if self.items.is_empty() {
            return "TODO LIST: (empty)".into();
        }

        self.items
            .iter()
            .map(|item| {
                format!(
                    "[{}] [{}] #{} {}",
                    item.status, item.priority, item.id, item.title
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    // -------------------------------------------------------------------------
    // Compaction summary
    // -------------------------------------------------------------------------

    /// Generate a brief text summary for compaction to reference.
    /// Format:
    /// ```text
    /// TODO LIST (3 pending, 1 in_progress, 2 done):
    /// [HIGH] #1: Fix auth bug (pending)
    /// [MED]  #3: Add unit tests (in_progress)
    /// [LOW]  #5: Update README (pending)
    /// -- Completed: #2 (Setup CI), #4 (Refactor DB)
    /// ```
    pub fn summary_for_compaction(&self) -> String {
        if self.items.is_empty() {
            return "TODO LIST: (empty)".to_string();
        }

        let pending = self
            .items
            .iter()
            .filter(|i| i.status == TodoStatus::Pending)
            .count();
        let in_progress = self
            .items
            .iter()
            .filter(|i| i.status == TodoStatus::InProgress)
            .count();
        let done = self
            .items
            .iter()
            .filter(|i| i.status == TodoStatus::Done)
            .count();

        let mut lines = Vec::new();
        lines.push(format!(
            "TODO LIST ({} pending, {} in_progress, {} done):",
            pending, in_progress, done
        ));

        // Active items (pending + in_progress) shown in full
        for item in self.items.iter().filter(|i| i.status != TodoStatus::Done) {
            let priority_tag = format!("[{:<4}]", item.priority.to_string());
            lines.push(format!(
                "{} #{}: {} ({})",
                priority_tag, item.id, item.title, item.status
            ));
        }

        // Completed items shown compressed
        let completed: Vec<String> = self
            .items
            .iter()
            .filter(|i| i.status == TodoStatus::Done)
            .map(|i| format!("#{} ({})", i.id, i.title))
            .collect();

        if !completed.is_empty() {
            lines.push(format!("-- Completed: {}", completed.join(", ")));
        }

        lines.join("\n")
    }
}

impl Default for TodoList {
    fn default() -> Self {
        Self::new()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_and_read() {
        let mut list = TodoList::new();
        list.create("First task".into(), TodoPriority::High);
        list.create("Second task".into(), TodoPriority::Low);

        let items = list.read();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, 1);
        assert_eq!(items[0].title, "First task");
        assert_eq!(items[0].priority, TodoPriority::High);
        assert_eq!(items[0].status, TodoStatus::Pending);
        assert_eq!(items[1].id, 2);
    }

    #[test]
    fn test_edit() {
        let mut list = TodoList::new();
        list.create("Original".into(), TodoPriority::Medium);

        let item = list
            .edit(1, Some("Updated".into()), Some(TodoPriority::High), None)
            .unwrap();
        assert_eq!(item.title, "Updated");
        assert_eq!(item.priority, TodoPriority::High);
        assert_eq!(item.status, TodoStatus::Pending);

        // Edit non-existent
        assert!(list.edit(99, None, None, None).is_err());
    }

    #[test]
    fn test_delete() {
        let mut list = TodoList::new();
        list.create("A".into(), TodoPriority::Low);
        list.create("B".into(), TodoPriority::Low);
        list.create("C".into(), TodoPriority::Low);

        let deleted = list.delete(&[1, 3]).unwrap();
        assert_eq!(deleted, vec![1, 3]);
        assert_eq!(list.read().len(), 1);
        assert_eq!(list.read()[0].id, 2);

        // Delete non-existent
        assert!(list.delete(&[99]).is_err());
    }

    #[test]
    fn test_complete() {
        let mut list = TodoList::new();
        list.create("Task".into(), TodoPriority::Medium);

        let completed = list.complete(&[1]).unwrap();
        assert_eq!(completed, vec![1]);
        assert_eq!(list.read()[0].status, TodoStatus::Done);
        assert!(list.read()[0].completed_at.is_some());

        // Complete non-existent
        assert!(list.complete(&[99]).is_err());
    }

    #[test]
    fn test_reorder() {
        let mut list = TodoList::new();
        list.create("A".into(), TodoPriority::Low);
        list.create("B".into(), TodoPriority::Medium);
        list.create("C".into(), TodoPriority::High);

        list.reorder(&[3, 1, 2]).unwrap();
        let items = list.read();
        assert_eq!(items[0].id, 3);
        assert_eq!(items[1].id, 1);
        assert_eq!(items[2].id, 2);

        // Reorder with missing ID
        assert!(list.reorder(&[3, 1]).is_err());
    }

    #[test]
    fn test_summary_for_compaction() {
        let mut list = TodoList::new();
        list.create("Fix auth bug".into(), TodoPriority::High);
        list.create("Setup CI".into(), TodoPriority::Medium);
        list.create("Add unit tests".into(), TodoPriority::Medium);

        list.complete(&[2]).unwrap();
        list.edit(3, None, None, Some(TodoStatus::InProgress))
            .unwrap();

        let summary = list.summary_for_compaction();
        assert!(summary.contains("1 pending"));
        assert!(summary.contains("1 in_progress"));
        assert!(summary.contains("1 done"));
        assert!(summary.contains("Fix auth bug"));
        assert!(summary.contains("Completed: #2"));
    }

    #[test]
    fn test_empty_summary() {
        let list = TodoList::new();
        assert_eq!(list.summary_for_compaction(), "TODO LIST: (empty)");
    }
}
