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
}

impl TodoReminder {
    pub(super) fn new() -> Self {
        Self {
            calls_since_touch: 0,
        }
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

    /// The turn is closing with work still open: say so, once.
    pub(super) fn closing_note(list: &TodoList) -> Option<String> {
        if list.is_empty() || list.is_finished() {
            return None;
        }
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

    /// The bug this exists for: work goes by, the list does not move, and
    /// nobody says anything. Six calls is the threshold.
    #[test]
    fn the_note_arrives_after_the_configured_calls_with_items_open() {
        let mut reminder = TodoReminder::new();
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
        let mut reminder = TodoReminder::new();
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
        let mut reminder = TodoReminder::new();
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
        let mut reminder = TodoReminder::new();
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
        let mut list = list(&["hecho", "a medias", "sin empezar"]);
        done(&mut list, &[1]);
        let note = TodoReminder::closing_note(&list).expect("a note is due");
        assert!(note.contains("2 todo item(s) still open"), "{note}");
        assert!(note.contains("#2 a medias"), "{note}");
        assert!(note.contains("#3 sin empezar"), "{note}");
        assert!(!note.contains("hecho"), "{note}");
    }

    #[test]
    fn closing_a_finished_or_empty_list_says_nothing() {
        let mut finished = list(&["uno"]);
        done(&mut finished, &[1]);
        assert_eq!(TodoReminder::closing_note(&finished), None);
        assert_eq!(TodoReminder::closing_note(&TodoList::new()), None);
    }
}
