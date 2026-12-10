//! The note the harness gives the model when the todo list stops moving.
//!
//! The list was written at the start of the work and then left behind: half
//! the work done, `0/6` marked, and the last item still open when the agent
//! reported (seen 12-11, in the encargo 20 run and on Windows). The prompt
//! asks for the list to be kept current and always did; what was missing is
//! the harness noticing, because a model deep in a tool loop does not reread
//! its own instructions.
//!
//! Nothing here reads the model's prose. The evidence is the list itself and
//! the count of tool calls made since it was last touched.

use super::*;

/// Tool calls that may pass with the list untouched before the model is
/// reminded. One batch is usually one to four calls, so six means the list
/// survived a whole round of work without a mark — enough to be stale, early
/// enough to still be useful. Neither reference harness (opencode, codex)
/// numbers this; both only ask in the prompt, and that is what was not
/// working.
pub(super) const CALLS_BEFORE_REMINDER: usize = 6;

/// Every tool call moves the count; a todo call is what moves it back.
pub(super) fn touches_the_list(tool: &ToolType) -> bool {
    matches!(
        tool,
        ToolType::TodoCreate
            | ToolType::TodoEdit
            | ToolType::TodoDelete
            | ToolType::TodoComplete
            | ToolType::TodoReorder
            | ToolType::TodoRead
            | ToolType::TodoLists
            | ToolType::TodoTake
            | ToolType::TodoRelease
    )
}

pub(super) struct TodoReminder {
    calls_since_touch: usize,
    /// Tool calls of this run that were work, not list upkeep.
    work_calls_this_run: usize,
    /// The open set the person has already been told about at a turn close.
    closing_announced: Option<String>,
    closing_store: ClosingNoteStore,
}

/// What the closing note announced, and where the session keeps it. The TUI
/// builds a fresh `Agent` for every message and a resumed session starts from
/// disk, so the set already announced belongs to the session's state dir and
/// not to the agent that said it — the same shape as `ReviewerStore`.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct AnnouncedOpenSet {
    /// The list and the state it was in: `L3:#1 pending,#2 in_progress`.
    #[serde(default)]
    open_set: String,
}

struct ClosingNoteStore {
    path: std::path::PathBuf,
}

impl ClosingNoteStore {
    fn in_state_dir(state_dir: &std::path::Path) -> Self {
        Self {
            path: state_dir.join("todo_closing_note.json"),
        }
    }

    fn load(&self) -> Option<String> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        let record: AnnouncedOpenSet = serde_json::from_str(&text).ok()?;
        (!record.open_set.is_empty()).then_some(record.open_set)
    }

    fn save(&self, open_set: &str) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let record = AnnouncedOpenSet {
            open_set: open_set.to_string(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&record) {
            let _ = std::fs::write(&self.path, text);
        }
    }

    fn clear(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl TodoReminder {
    pub(super) fn in_state_dir(state_dir: &std::path::Path) -> Self {
        let closing_store = ClosingNoteStore::in_state_dir(state_dir);
        Self {
            calls_since_touch: 0,
            work_calls_this_run: 0,
            closing_announced: closing_store.load(),
            closing_store,
        }
    }

    /// A new run starts: what the previous one did no longer counts.
    pub(super) fn start_run(&mut self) {
        self.work_calls_this_run = 0;
    }

    /// Whether this run did any work. The closing note is for a run that
    /// worked and left the list behind. A run that only answered — a passing
    /// question in a session whose list is still open from earlier — did
    /// nothing to mark, and nagging it would cost a model call on every turn
    /// and push it to resume work nobody asked for.
    pub(super) fn worked_this_run(&self) -> bool {
        self.work_calls_this_run > 0
    }

    /// Called for every finished tool call. `None` when there is nothing to
    /// say; otherwise the note, and the count restarts, so the same note is
    /// never attached to two calls in a row.
    pub(super) fn after_tool_call(
        &mut self,
        tool: Option<&ToolType>,
        list: &TodoList,
    ) -> Option<String> {
        if tool.is_some_and(touches_the_list) {
            self.calls_since_touch = 0;
            return None;
        }
        self.work_calls_this_run += 1;
        if list.is_empty() || list.is_finished() {
            self.calls_since_touch = 0;
            return None;
        }
        self.calls_since_touch += 1;
        if self.calls_since_touch < CALLS_BEFORE_REMINDER {
            return None;
        }
        self.calls_since_touch = 0;
        Some(format!(
            "[System note: the todo list has not moved in {CALLS_BEFORE_REMINDER} tool calls.\n\
             Mark what you have finished before doing anything else, and put the one thing you \
             are doing now in progress — {} open. The list is the only progress the person can \
             see, and it cannot see the work you have already done unless you mark it.]",
            list.headline()
        ))
    }

    /// The turn is closing with work still open: say so, once per open set.
    ///
    /// The person has already read the note for a set of items, so repeating it
    /// at the end of every turn earned a second closing answer in each of them
    /// (Windows TUI, Muse Ember, 10-12 03:12–03:19). What counts is the set:
    /// the list and each open item with its state, never the model's prose.
    pub(super) fn closing_note(&mut self, list: &TodoList) -> Option<String> {
        let Some(open_set) = Self::open_set(list) else {
            // Nothing is open: whatever was announced is over. Ids restart
            // when a list is cleared and rebuilt, so a set that looks the same
            // later is a new set and gets its note.
            self.forget_open_set();
            return None;
        };
        if self.closing_announced.as_deref() == Some(open_set.as_str()) {
            return None;
        }
        self.closing_announced = Some(open_set.clone());
        self.closing_store.save(&open_set);
        let open = list
            .read()
            .iter()
            .filter(|item| item.status != TodoStatus::Done)
            .map(|item| format!("#{} {}", item.id, item.title))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "[System note: you are finishing the turn with {} todo item(s) still open: {open}.\n\
             Either finish them now, or say plainly in your answer which ones you did not do \
             and why. Marking the ones you did finish is not optional: as the list stands, the \
             person sees the work as undone.]",
            list.read()
                .iter()
                .filter(|item| item.status != TodoStatus::Done)
                .count()
        ))
    }

    /// The open set as one line: the list, then every item still open with its
    /// state. `None` when nothing is open. Two turns that produce the same line
    /// have the same list in front of the person, and it has been announced.
    fn open_set(list: &TodoList) -> Option<String> {
        let open = list
            .read()
            .iter()
            .filter(|item| item.status != TodoStatus::Done)
            .map(|item| format!("#{} {}", item.id, item.status))
            .collect::<Vec<_>>();
        if open.is_empty() {
            return None;
        }
        let mut line = list.list_id().to_string();
        line.push(':');
        line.push_str(&open.join(","));
        Some(line)
    }

    fn forget_open_set(&mut self) {
        if self.closing_announced.take().is_some() {
            self.closing_store.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(titles: &[&str]) -> TodoList {
        let mut list = TodoList::new();
        for title in titles {
            list.create(title.to_string(), TodoPriority::Medium);
        }
        list
    }

    fn done(list: &mut TodoList, ids: &[u32]) {
        for id in ids {
            list.edit(*id, None, None, Some(TodoStatus::Done)).unwrap();
        }
    }

    /// A reminder with a state dir of its own; the guard keeps the dir alive
    /// for as long as the test runs.
    fn reminder() -> (tempfile::TempDir, TodoReminder) {
        let dir = tempfile::TempDir::new().unwrap();
        let reminder = TodoReminder::in_state_dir(dir.path());
        (dir, reminder)
    }

    /// The bug this exists for: work goes by, the list does not move, and
    /// nobody says anything. Six calls is the threshold.
    #[test]
    fn the_note_arrives_after_the_configured_calls_with_items_open() {
        let (_state, mut reminder) = reminder();
        let list = list(&["uno", "dos"]);
        for call in 1..CALLS_BEFORE_REMINDER {
            assert_eq!(
                reminder.after_tool_call(Some(&ToolType::ReadFile), &list),
                None,
                "call {call} is too early"
            );
        }
        let note = reminder
            .after_tool_call(Some(&ToolType::ReadFile), &list)
            .expect("the note lands on the sixth call");
        assert!(note.contains("has not moved"), "{note}");
        assert!(note.contains("2 pending"), "{note}");
    }

    /// A note on every call afterwards would be noise the model learns to
    /// ignore; the count restarts and it has to go quiet again.
    #[test]
    fn the_note_is_not_repeated_on_every_call() {
        let (_state, mut reminder) = reminder();
        let list = list(&["uno"]);
        for _ in 0..CALLS_BEFORE_REMINDER {
            reminder.after_tool_call(Some(&ToolType::ReadFile), &list);
        }
        for _ in 0..CALLS_BEFORE_REMINDER - 1 {
            assert_eq!(
                reminder.after_tool_call(Some(&ToolType::ReadFile), &list),
                None
            );
        }
        assert!(
            reminder
                .after_tool_call(Some(&ToolType::ReadFile), &list)
                .is_some(),
            "it comes back once the list has been ignored that long again"
        );
    }

    /// Touching the list is the answer to the note, so it earns the whole
    /// interval again.
    #[test]
    fn touching_the_list_restarts_the_count() {
        let (_state, mut reminder) = reminder();
        let list = list(&["uno"]);
        for _ in 0..CALLS_BEFORE_REMINDER - 1 {
            reminder.after_tool_call(Some(&ToolType::ReadFile), &list);
        }
        assert_eq!(
            reminder.after_tool_call(Some(&ToolType::TodoComplete), &list),
            None
        );
        for _ in 0..CALLS_BEFORE_REMINDER - 1 {
            assert_eq!(
                reminder.after_tool_call(Some(&ToolType::ReadFile), &list),
                None
            );
        }
    }

    /// A finished list needs no chasing, and neither does no list at all.
    #[test]
    fn a_complete_or_empty_list_is_left_alone() {
        let (_state, mut reminder) = reminder();
        let mut finished = list(&["uno"]);
        done(&mut finished, &[1]);
        let empty = TodoList::new();
        for _ in 0..CALLS_BEFORE_REMINDER * 2 {
            assert_eq!(
                reminder.after_tool_call(Some(&ToolType::ReadFile), &finished),
                None
            );
            assert_eq!(
                reminder.after_tool_call(Some(&ToolType::ReadFile), &empty),
                None
            );
        }
    }

    /// Closing the turn with work open is the other half of the report: it
    /// names what is left so the answer cannot quietly skip it.
    #[test]
    fn closing_with_open_items_names_them() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut reminder = TodoReminder::in_state_dir(dir.path());
        let mut list = list(&["hecho", "a medias", "sin empezar"]);
        done(&mut list, &[1]);
        let note = reminder.closing_note(&list).expect("a note is due");
        assert!(note.contains("2 todo item(s) still open"), "{note}");
        assert!(note.contains("#2 a medias"), "{note}");
        assert!(note.contains("#3 sin empezar"), "{note}");
        assert!(!note.contains("hecho"), "{note}");
    }

    /// The bug: the note said the same thing at the end of every turn while
    /// the same items stayed open, and the person got two closing answers per
    /// turn (Windows TUI, 10-12). A set already announced earns silence.
    #[test]
    fn the_closing_note_comes_once_per_open_set() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut reminder = TodoReminder::in_state_dir(dir.path());
        let mut list = list(&["uno", "dos"]);
        done(&mut list, &[1]);
        assert!(reminder.closing_note(&list).is_some(), "the first close says it");
        assert_eq!(
            reminder.closing_note(&list),
            None,
            "the same open set is not announced twice"
        );
    }

    /// A set the person has not seen yet is worth a note: marking an item
    /// changes what there is to say.
    #[test]
    fn a_changed_open_set_is_announced_again() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut reminder = TodoReminder::in_state_dir(dir.path());
        let mut list = list(&["uno", "dos"]);
        assert!(reminder.closing_note(&list).is_some());
        done(&mut list, &[2]);
        let note = reminder
            .closing_note(&list)
            .expect("what is left is a new set");
        assert!(note.contains("1 todo item(s) still open"), "{note}");
        assert_eq!(reminder.closing_note(&list), None, "and it is said once");
    }

    /// The TUI builds a fresh `Agent` for every message, and a resumed session
    /// starts from disk: what was already announced is the session's, so it
    /// lives in the session's state dir.
    #[test]
    fn the_announcement_outlives_the_agent() {
        let dir = tempfile::TempDir::new().unwrap();
        let list = list(&["uno", "dos"]);
        let mut first = TodoReminder::in_state_dir(dir.path());
        assert!(first.closing_note(&list).is_some());

        let mut rebuilt = TodoReminder::in_state_dir(dir.path());
        assert_eq!(
            rebuilt.closing_note(&list),
            None,
            "a new turn of the same session does not repeat the note"
        );
    }

    /// Finishing the list ends what was announced: a later list that happens
    /// to reuse the same ids and titles is a new set, not the old one.
    #[test]
    fn a_finished_list_forgets_what_it_announced() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut reminder = TodoReminder::in_state_dir(dir.path());
        let mut first = list(&["uno", "dos"]);
        assert!(reminder.closing_note(&first).is_some());
        done(&mut first, &[1, 2]);
        assert_eq!(reminder.closing_note(&first), None, "nothing is open");

        let second = list(&["uno", "dos"]);
        assert_eq!(second.read()[0].id, 1, "the ids really do come back");
        assert!(
            reminder.closing_note(&second).is_some(),
            "a list finished and started again is announced afresh"
        );
    }

    /// The closing note is for a run that worked. Upkeep of the list is not
    /// work, and a new run starts from zero.
    #[test]
    fn only_a_run_that_did_work_counts_as_having_worked() {
        let list = list(&["uno", "dos"]);
        let (_state, mut reminder) = reminder();
        assert!(!reminder.worked_this_run());
        reminder.after_tool_call(Some(&ToolType::TodoComplete), &list);
        assert!(!reminder.worked_this_run(), "list upkeep is not work");
        reminder.after_tool_call(Some(&ToolType::ReadFile), &list);
        assert!(reminder.worked_this_run());
        reminder.start_run();
        assert!(!reminder.worked_this_run(), "a new run starts clean");
    }

    #[test]
    fn closing_a_finished_or_empty_list_says_nothing() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut reminder = TodoReminder::in_state_dir(dir.path());
        let mut finished = list(&["uno"]);
        done(&mut finished, &[1]);
        assert_eq!(reminder.closing_note(&finished), None);
        assert_eq!(reminder.closing_note(&TodoList::new()), None);
    }
}
