use blazer_common::tx;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    /// `L<n>`, made by [`TodoStore`]. Empty only for a list never stored.
    #[serde(default)]
    list_id: String,
    /// What the list is for, in words; given by the agent.
    #[serde(default)]
    name: String,
    /// The session the list is hooked to; `None` is free.
    #[serde(default)]
    owner: Option<TodoOwner>,
    items: Vec<TodoItem>,
    next_id: u32,
}

/// Who holds a list. The process fields tell a live hook from one left behind
/// by a run that ended: when Blazer starts again every list is free.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TodoOwner {
    pub session_id: String,
    pub pid: u32,
    /// Random per process: a restarted container reuses pid 1.
    pub instance: String,
}

impl TodoList {
    pub fn new() -> Self {
        Self {
            list_id: String::new(),
            name: String::new(),
            owner: None,
            items: Vec::new(),
            next_id: 1,
        }
    }

    /// Drop every item, keeping the list's identity (a "replace all").
    pub fn clear_items(&mut self) {
        self.items.clear();
        self.next_id = 1;
    }

    pub fn list_id(&self) -> &str {
        &self.list_id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn owner(&self) -> Option<&TodoOwner> {
        self.owner.as_ref()
    }

    /// Nothing left to do: empty, or every item done.
    pub fn is_finished(&self) -> bool {
        self.items.iter().all(|i| i.status == TodoStatus::Done)
    }

    /// One line for listings: `L3 «name» — 2 pending, 1 in progress, 4 done`.
    pub fn headline(&self) -> String {
        let count = |status: TodoStatus| self.items.iter().filter(|i| i.status == status).count();
        format!(
            "{} «{}» — {} pending, {} in progress, {} done",
            self.list_id,
            self.name,
            count(TodoStatus::Pending),
            count(TodoStatus::InProgress),
            count(TodoStatus::Done)
        )
    }

    /// When anything in the list last happened (an item made or finished).
    pub fn last_activity(&self) -> Option<u64> {
        self.items
            .iter()
            .map(|item| item.completed_at.unwrap_or(0).max(item.created_at))
            .max()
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
// TodoStore — the lists of one project, one file each
// =============================================================================

/// How long a free list may sit untouched and still be offered to a session
/// that never asked about it. A week: long enough that a weekend or a holiday
/// keeps the work reachable, short enough that "shall we resume this?" cannot
/// open a conversation about a month-old list.
pub const ANNOUNCE_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The todo lists of one project (design 2026-09-18, decided 2026-10-26):
/// `<scope>/todos/L<n>.json`. A list is free or hooked to one session; hooked
/// is exclusive. A session that had a list gets it back; a new one only reads
/// the free, unfinished lists and takes one on purpose.
#[derive(Clone, Debug)]
pub struct TodoStore {
    dir: PathBuf,
}

fn process_instance() -> &'static str {
    static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    INSTANCE.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

fn this_owner(session_id: &str) -> TodoOwner {
    TodoOwner {
        session_id: session_id.to_string(),
        pid: std::process::id(),
        instance: process_instance().to_string(),
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // Signal 0 checks existence only. EPERM means it exists under another user.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true
}

impl TodoOwner {
    /// Held by a run that is still going.
    pub fn is_live(&self) -> bool {
        if self.pid == std::process::id() {
            self.instance == process_instance()
        } else {
            pid_alive(self.pid)
        }
    }
}

impl TodoStore {
    /// `scope` is the project directory (where plans live). A `todos.json`
    /// left there by the single shared list of before is imported as a free
    /// list, so nothing is lost.
    pub fn new(scope: &Path) -> Self {
        let store = Self {
            dir: scope.join("todos"),
        };
        let legacy = scope.join("todos.json");
        if legacy.exists() {
            if let Ok(mut old) = TodoList::load_from_path(&legacy) {
                if !old.is_empty() {
                    old.name = "Lista anterior (todos.json)".into();
                    old.owner = None;
                    if store.insert_new(old).is_err() {
                        return store;
                    }
                }
            }
            let _ = std::fs::rename(&legacy, scope.join("todos.json.imported"));
        }
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_of(&self, list_id: &str) -> PathBuf {
        self.dir.join(format!("{list_id}.json"))
    }

    fn load(&self, list_id: &str) -> Option<TodoList> {
        let raw = std::fs::read_to_string(self.path_of(list_id)).ok()?;
        let mut list: TodoList = serde_json::from_str(&raw).ok()?;
        list.list_id = list_id.to_string();
        Some(list)
    }

    /// Every list of the project, by id.
    pub fn all(&self) -> Vec<TodoList> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut lists: Vec<TodoList> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                let id = name.strip_suffix(".json")?;
                id.strip_prefix('L')?.parse::<u32>().ok()?;
                self.load(id)
            })
            .collect();
        lists.sort_by_key(|list| list.list_id[1..].parse::<u32>().unwrap_or(0));
        lists
    }

    /// Store `list` under the next free id. `create_new` makes two sessions
    /// racing for the same number take different ones.
    fn insert_new(&self, mut list: TodoList) -> anyhow::Result<TodoList> {
        std::fs::create_dir_all(&self.dir)?;
        let mut n = self
            .all()
            .iter()
            .filter_map(|l| l.list_id[1..].parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        loop {
            let id = format!("L{n}");
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.path_of(&id))
            {
                Ok(_) => {
                    list.list_id = id;
                    list.save_to_path(&self.path_of(&list.list_id))?;
                    return Ok(list);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// The list hooked to `session_id`, re-hooked to this run: a session gets
    /// its own back as if the harness had never stopped.
    pub fn hooked_by(&self, session_id: &str) -> Option<TodoList> {
        let mut list = self
            .all()
            .into_iter()
            .find(|l| l.owner.as_ref().is_some_and(|o| o.session_id == session_id))?;
        let me = this_owner(session_id);
        if list.owner.as_ref() != Some(&me) {
            list.owner = Some(me);
            let _ = list.save_to_path(&self.path_of(&list.list_id));
        }
        Some(list)
    }

    /// Free lists with work left that `session_id` could take. Free finished
    /// lists are removed on the way: a list done end to end is not offered.
    ///
    /// Stale ones are not offered either. The offer reaches the model as a
    /// note at the top of the turn, and a list nobody has touched for weeks is
    /// archaeology: on 2026-11-30 a fresh conversation in `~/proyectos` was
    /// handed a nineteen-day-old list and the model opened by offering to
    /// resume it instead of answering "hola". Nothing is lost — the file stays
    /// where it was and `todo_lists` still finds it — it is just not announced.
    ///
    /// The finished-list filter goes FIRST: it has the side effect of deleting
    /// the file, and a filter that never runs deletes nothing.
    pub fn free_unfinished(&self, session_id: &str) -> Vec<TodoList> {
        self.all()
            .into_iter()
            .filter(|l| match &l.owner {
                Some(o) if o.session_id == session_id => false,
                Some(o) => !o.is_live(),
                None => true,
            })
            .filter(|l| {
                if l.is_finished() {
                    let _ = std::fs::remove_file(self.path_of(&l.list_id));
                    false
                } else {
                    true
                }
            })
            .filter(|l| self.touched_within(&l.list_id, ANNOUNCE_MAX_AGE))
            .collect()
    }

    /// Was this list written within `max_age`? The file's mtime is the evidence:
    /// every edit, take and release rewrites it, and a list has no `updated_at`
    /// of its own — adding one would leave every list already on disk without
    /// it, which is the age we are trying to measure.
    fn touched_within(&self, list_id: &str, max_age: Duration) -> bool {
        std::fs::metadata(self.path_of(list_id))
            .and_then(|meta| meta.modified())
            .map(|modified| {
                SystemTime::now()
                    .duration_since(modified)
                    // A stamp in the future is a clock that moved, not a stale
                    // list: treat it as fresh rather than hide it.
                    .map(|age| age <= max_age)
                    .unwrap_or(true)
            })
            .unwrap_or(false)
    }

    /// Unhook whatever `session_id` holds (a session has one list).
    fn release_session(&self, session_id: &str) {
        for mut list in self.all() {
            if list
                .owner
                .as_ref()
                .is_some_and(|o| o.session_id == session_id)
            {
                list.owner = None;
                let _ = list.save_to_path(&self.path_of(&list.list_id));
            }
        }
    }

    /// A new list hooked to `session_id`, which lets go of the one it had.
    pub fn create(&self, session_id: &str, name: &str) -> anyhow::Result<TodoList> {
        self.release_session(session_id);
        let mut list = TodoList::new();
        list.name = name.trim().to_string();
        list.owner = Some(this_owner(session_id));
        self.insert_new(list)
    }

    /// Hook a free list to `session_id`. A list held by a live session is
    /// refused: releasing it is the person's call (`/todo release`).
    pub fn take(&self, session_id: &str, list_id: &str) -> Result<TodoList, String> {
        let mut list = self.load(list_id).ok_or_else(|| {
            tx!(
                "There is no list {list_id} in this project.",
                "No hay ninguna lista {list_id} en este proyecto."
            )
        })?;
        if let Some(owner) = &list.owner {
            if owner.session_id != session_id && owner.is_live() {
                return Err(tx!(
                    "List {list_id} is hooked to another live session ({}). Only the person can let it go, with /todo release {list_id}.",
                    "La lista {list_id} está enganchada a otra sesión activa ({}). Solo la persona puede soltarla, con /todo release {list_id}.",
                    owner.session_id
                ));
            }
        }
        self.release_session(session_id);
        list.owner = Some(this_owner(session_id));
        list.save_to_path(&self.path_of(list_id))
            .map_err(|e| e.to_string())?;
        Ok(list)
    }

    /// Set a list free, whoever holds it. Kept on disk with its items.
    pub fn release(&self, list_id: &str) -> Result<TodoList, String> {
        let mut list = self.load(list_id).ok_or_else(|| {
            tx!(
                "There is no list {list_id} in this project.",
                "No hay ninguna lista {list_id} en este proyecto."
            )
        })?;
        list.owner = None;
        list.save_to_path(&self.path_of(list_id))
            .map_err(|e| e.to_string())?;
        Ok(list)
    }

    /// Remove a list for good.
    pub fn delete(&self, list_id: &str) -> Result<(), String> {
        std::fs::remove_file(self.path_of(list_id)).map_err(|_| {
            tx!(
                "There is no list {list_id} in this project.",
                "No hay ninguna lista {list_id} en este proyecto."
            )
        })
    }

    /// Write `list` back, only while it is still `session_id`'s: after a
    /// `/todo release` or a take by someone else, the old holder must not
    /// write over it.
    pub fn save(&self, list: &TodoList, session_id: &str) -> anyhow::Result<()> {
        let on_disk = self.load(&list.list_id);
        let still_mine = on_disk
            .as_ref()
            .and_then(|l| l.owner.as_ref())
            .is_some_and(|o| o.session_id == session_id);
        if !still_mine {
            anyhow::bail!(
                "{}",
                tx!(
                    "List {} is no longer hooked to this session (it was let go or taken by someone else). Create a new one with todo_create or see the free ones with todo_lists.",
                    "La lista {} ya no está enganchada a esta sesión (la soltaron o la tomó otra). Crea una nueva con todo_create o mira las libres con todo_lists.",
                    list.list_id
                )
            );
        }
        let mut list = list.clone();
        list.owner = on_disk.and_then(|l| l.owner);
        list.save_to_path(&self.path_of(&list.list_id))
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

#[cfg(test)]
mod store_tests {
    use super::*;

    fn store() -> (tempfile::TempDir, TodoStore) {
        let dir = tempfile::TempDir::new().unwrap();
        let store = TodoStore::new(dir.path());
        (dir, store)
    }

    // Lists have an id
    // of their own, made by Blazer; the session that made one owns it.
    #[test]
    fn a_new_list_gets_its_own_id_and_is_hooked_to_its_creator() {
        let (_dir, store) = store();
        let first = store.create("s1", "Deck: estilo").unwrap();
        let second = store.create("s2", "Blazer: permisos").unwrap();
        assert_eq!(first.list_id(), "L1");
        assert_eq!(second.list_id(), "L2");
        assert_eq!(first.name(), "Deck: estilo");
        assert_eq!(store.hooked_by("s1").unwrap().list_id(), "L1");
        assert!(store.hooked_by("s3").is_none());
    }

    // A session that already had a list finds it again, as if the harness had
    // never stopped.
    #[test]
    fn a_session_gets_its_own_list_back() {
        let (dir, store) = store();
        let mut list = store.create("s1", "tarea").unwrap();
        list.create("paso uno".into(), TodoPriority::High);
        store.save(&list, "s1").unwrap();
        let reopened = TodoStore::new(dir.path());
        let back = reopened.hooked_by("s1").unwrap();
        assert_eq!(back.read().len(), 1);
        assert_eq!(back.read()[0].title, "paso uno");
    }

    // Hooked is exclusive; a new session only reads the free, unfinished ones
    // and takes one on purpose.
    #[test]
    fn hooked_lists_are_exclusive_and_free_ones_are_taken_on_purpose() {
        let (_dir, store) = store();
        let mut held = store.create("s1", "mía").unwrap();
        held.create("a".into(), TodoPriority::Low);
        store.save(&held, "s1").unwrap();
        assert!(store.take("s2", "L1").is_err(), "held by a live session");
        assert!(store.free_unfinished("s2").is_empty());

        store.release("L1").unwrap();
        let free = store.free_unfinished("s2");
        assert_eq!(free.len(), 1);
        assert!(store.hooked_by("s2").is_none(), "reading is not taking");
        let taken = store.take("s2", "L1").unwrap();
        assert_eq!(taken.read().len(), 1);
        assert_eq!(store.hooked_by("s2").unwrap().list_id(), "L1");
        assert!(store.hooked_by("s1").is_none());
        // The old owner can no longer write over it.
        assert!(store.save(&held, "s1").is_err());
    }

    // When Blazer starts again, every list is free: the owner recorded on disk
    // belongs to a process that is gone.
    #[test]
    fn lists_of_a_finished_process_are_free() {
        let (dir, store) = store();
        let mut list = store.create("s1", "vieja").unwrap();
        list.create("pendiente".into(), TodoPriority::Low);
        store.save(&list, "s1").unwrap();
        let path = dir.path().join("todos").join("L1.json");
        let mut raw: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        raw["owner"]["instance"] = serde_json::json!("another-run");
        std::fs::write(&path, raw.to_string()).unwrap();

        assert_eq!(store.free_unfinished("s2").len(), 1);
        // Its own session still gets it back by default.
        assert_eq!(store.hooked_by("s1").unwrap().list_id(), "L1");
    }

    // A list finished end to end is not offered; it is removed.
    #[test]
    fn a_free_finished_list_is_removed() {
        let (dir, store) = store();
        let mut list = store.create("s1", "hecha").unwrap();
        list.create("único".into(), TodoPriority::Low);
        list.complete(&[1]).unwrap();
        store.save(&list, "s1").unwrap();
        store.release("L1").unwrap();
        assert!(store.free_unfinished("s2").is_empty());
        assert!(!dir.path().join("todos").join("L1.json").exists());
    }

    // 2026-11-30: a new conversation was offered a list last touched nineteen
    // days before, and the model opened by offering to resume it. A free list
    // is announced only while it is alive: work left AND touched this week.
    // Old ones stay on disk — the todo tools still list them.
    #[test]
    fn a_free_list_left_untouched_for_weeks_is_not_announced() {
        let (dir, store) = store();
        let mut list = store.create("s1", "Encargos 11-11").unwrap();
        list.create("pendiente".into(), TodoPriority::Low);
        store.save(&list, "s1").unwrap();
        store.release("L1").unwrap();
        let path = dir.path().join("todos").join("L1.json");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(19 * 24 * 3600))
            .unwrap();

        assert!(
            store.free_unfinished("s2").is_empty(),
            "nineteen days old is not something to open with"
        );
        assert!(
            store.all().iter().any(|l| l.list_id() == "L1"),
            "and it is not deleted: the tools still find it"
        );
    }

    // The other side of the same rule: a list touched this week is announced.
    #[test]
    fn a_free_list_touched_this_week_is_still_announced() {
        let (dir, store) = store();
        let mut list = store.create("s1", "de ayer").unwrap();
        list.create("pendiente".into(), TodoPriority::Low);
        store.save(&list, "s1").unwrap();
        store.release("L1").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(dir.path().join("todos").join("L1.json"))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(2 * 24 * 3600))
            .unwrap();

        let free = store.free_unfinished("s2");
        assert_eq!(free.len(), 1, "two days is work someone may continue");
        assert_eq!(free[0].name(), "de ayer");
    }

    // The single todos.json of before becomes one free list, nothing lost.
    #[test]
    fn the_old_shared_file_is_imported_as_a_free_list() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut old = TodoList::new();
        old.create("de antes".into(), TodoPriority::Medium);
        old.save_to_path(&dir.path().join("todos.json")).unwrap();

        let store = TodoStore::new(dir.path());
        let free = store.free_unfinished("s1");
        assert_eq!(free.len(), 1);
        assert_eq!(free[0].read()[0].title, "de antes");
        assert!(!dir.path().join("todos.json").exists());
    }

    #[test]
    fn a_missing_list_is_reported_in_the_persons_language() {
        let dir = tempfile::TempDir::new().unwrap();
        let store = TodoStore::new(dir.path());
        let error = store.release("L9").unwrap_err();
        assert_eq!(error, "No hay ninguna lista L9 en este proyecto.");
        let english = blazer_common::lang::with_spanish(false, || store.release("L9").unwrap_err());
        assert_eq!(english, "There is no list L9 in this project.");
    }
}
