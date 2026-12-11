//! Messages the person sent while the agent works, waiting for the model.
//!
//! The injection channel is fire-and-forget: once a message is in it, nobody
//! can change it. The web keeps such messages pinned above the composer, where
//! the person may still edit or withdraw them, and asked (2026-10-22) that a
//! message being edited must not go out half-written. So they wait here
//! instead: the host edits, locks, withdraws or hurries them by id, and the
//! agent takes the unlocked ones at the next point the model can read them (a
//! tool result, or the end of its reply) and reports each delivery by id.

use std::sync::Mutex;

use blazer_common::llm::ImageAttachment;

#[derive(Debug, Clone, PartialEq)]
pub struct PendingInjection {
    /// The client's id for the message, echoed back on delivery.
    pub id: String,
    /// What the person wrote — the part an edit replaces.
    pub text: String,
    /// The attachment note for files the model cannot see as pictures. Kept
    /// apart so editing the words never drops the files.
    pub note: Option<String>,
    /// Pictures the agent's model can see natively.
    pub images: Vec<ImageAttachment>,
    /// The client already uploaded these pictures into the session's record
    /// (the web writes an attachment entry with the upload). Without it — the
    /// TUI hands over a pasted file — the agent copies them into the session's
    /// assets and records them when the message is delivered, so the
    /// transcript keeps its picture after a reload.
    pub images_stored: bool,
    /// Being edited: not delivered until unlocked.
    pub locked: bool,
    /// Queued with Enter: read when the turn in flight ends, never at a tool
    /// boundary in the middle of it (lote 192).
    pub after_turn: bool,
    /// Sent with Ctrl+Shift+Enter: the text is a change of direction, so the
    /// model reads it wrapped as one.
    pub steer: bool,
}

#[derive(Debug, Default)]
pub struct InjectionBox {
    entries: Mutex<Vec<PendingInjection>>,
}

impl PendingInjection {
    /// The text the model receives: the words, then the attachment note, and —
    /// when this is a steer — the wrapper that says the task has changed.
    pub fn model_text(&self) -> String {
        let body = match self.note.as_deref() {
            Some(note) if self.text.trim().is_empty() => {
                format!("Please inspect the uploaded attachment(s) for this turn.\n\n{note}")
            }
            Some(note) => format!("{}\n\n{}", self.text, note),
            None if self.text.trim().is_empty() && !self.images.is_empty() => {
                "Look at the attached image(s).".to_string()
            }
            None => self.text.clone(),
        };
        if !self.steer {
            return body;
        }
        // The same sentence the TUI's steer has always used: a direction
        // change, not an error, and the old approach stops here.
        format!(
            "[User has steered the task. This is a direction change, not an error.\n\
             Stop the current approach. New instruction follows.]\n{body}"
        )
    }
}

impl InjectionBox {
    pub fn push(&self, entry: PendingInjection) {
        self.lock_entries().push(entry);
    }

    /// Replace the text of a waiting message. False when it already left.
    pub fn edit(&self, id: &str, text: String) -> bool {
        match self.lock_entries().iter_mut().find(|e| e.id == id) {
            Some(entry) => {
                entry.text = text;
                true
            }
            None => false,
        }
    }

    /// Hold a message back while it is being edited, or release it.
    pub fn set_locked(&self, id: &str, locked: bool) -> bool {
        match self.lock_entries().iter_mut().find(|e| e.id == id) {
            Some(entry) => {
                entry.locked = locked;
                true
            }
            None => false,
        }
    }

    /// Turn a waiting message into a redirect, for a person who asked for one
    /// after sending it: the model then reads it as a change of direction and
    /// not as another note (lote 192).
    pub fn set_steer(&self, id: &str, steer: bool) -> bool {
        match self.lock_entries().iter_mut().find(|e| e.id == id) {
            Some(entry) => {
                entry.steer = steer;
                true
            }
            None => false,
        }
    }

    pub fn remove(&self, id: &str) -> Option<PendingInjection> {
        let mut entries = self.lock_entries();
        let at = entries.iter().position(|e| e.id == id)?;
        Some(entries.remove(at))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.lock_entries().iter().any(|e| e.id == id)
    }

    /// Everything ready to be read at a safe point of the turn in flight, in
    /// send order. Locked messages stay, and so do the ones queued for the end
    /// of the turn.
    pub fn take_ready(&self) -> Vec<PendingInjection> {
        self.take_matching(false)
    }

    /// Everything queued with Enter, ready now that the turn in flight is
    /// ending. Locked messages stay: an edit in progress is not a delivery.
    pub fn take_after_turn(&self) -> Vec<PendingInjection> {
        self.take_matching(true)
    }

    fn take_matching(&self, after_turn: bool) -> Vec<PendingInjection> {
        let mut entries = self.lock_entries();
        let (ready, held): (Vec<_>, Vec<_>) = entries
            .drain(..)
            .partition(|e| !e.locked && e.after_turn == after_turn);
        *entries = held;
        ready
    }

    pub fn is_empty(&self) -> bool {
        self.lock_entries().is_empty()
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, Vec<PendingInjection>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, text: &str) -> PendingInjection {
        PendingInjection {
            id: id.into(),
            text: text.into(),
            note: None,
            images: Vec::new(),
            images_stored: false,
            locked: false,
            after_turn: false,
            steer: false,
        }
    }

    // Lote 192: Enter is a message for the END of the turn. The middle of a
    // reply is where a tool-result boundary sits, and reading it there is what
    // Ctrl+Enter («ya») means — not this.
    #[test]
    fn a_queued_message_waits_for_the_end_of_the_turn() {
        let inbox = InjectionBox::default();
        let mut queued = entry("queue", "cuando termines");
        queued.after_turn = true;
        inbox.push(queued);
        inbox.push(entry("now", "ya"));

        let at_a_tool = inbox.take_ready();
        assert_eq!(at_a_tool.len(), 1, "only the «ya» one goes mid-turn");
        assert_eq!(at_a_tool[0].id, "now");

        let at_the_end = inbox.take_after_turn();
        assert_eq!(at_the_end.len(), 1);
        assert_eq!(at_the_end[0].id, "queue");
        assert!(inbox.is_empty());
    }

    #[test]
    fn a_queued_message_being_edited_waits_even_for_the_end_of_the_turn() {
        let inbox = InjectionBox::default();
        let mut queued = entry("queue", "a medio escribir");
        queued.after_turn = true;
        inbox.push(queued);
        assert!(inbox.set_locked("queue", true));
        assert!(inbox.take_after_turn().is_empty(), "held until it is saved");
        assert!(inbox.set_locked("queue", false));
        assert_eq!(inbox.take_after_turn().len(), 1);
    }

    // Ctrl+Shift+Enter: the same words, read as a change of direction. The
    // wrapper is the one the TUI's steer has always used, and it is the model
    // that has to see it — the person's own text is what the transcript keeps.
    #[test]
    fn a_steer_is_read_as_a_change_of_direction() {
        let inbox = InjectionBox::default();
        let mut steered = entry("steer", "no, por la otra rama");
        steered.steer = true;
        inbox.push(steered);

        let ready = inbox.take_ready();
        assert_eq!(ready.len(), 1, "a steer is read as soon as the call is cut");
        let text = ready[0].model_text();
        assert!(text.starts_with("[User has steered the task."), "{text}");
        assert!(text.ends_with("no, por la otra rama"), "{text}");
    }

    #[test]
    fn only_the_steer_carries_the_direction_change() {
        let inbox = InjectionBox::default();
        inbox.push(entry("now", "sigue por ahí"));
        let text = inbox.take_ready()[0].model_text();
        assert_eq!(text, "sigue por ahí", "a «ya» is read bare (2026-12-03)");
    }

    #[test]
    fn ready_messages_leave_in_send_order() {
        let inbox = InjectionBox::default();
        inbox.push(entry("a", "uno"));
        inbox.push(entry("b", "dos"));
        let ids: Vec<_> = inbox.take_ready().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["a", "b"]);
        assert!(inbox.is_empty());
    }

    #[test]
    fn a_message_being_edited_waits_until_it_is_released() {
        let inbox = InjectionBox::default();
        inbox.push(entry("a", "a medio escrib"));
        inbox.push(entry("b", "listo"));
        assert!(inbox.set_locked("a", true));
        let ids: Vec<_> = inbox.take_ready().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["b"], "the locked one stays behind");

        assert!(inbox.edit("a", "a medio escribir, ya terminado".into()));
        assert!(inbox.set_locked("a", false));
        let ready = inbox.take_ready();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].text, "a medio escribir, ya terminado");
    }

    #[test]
    fn editing_the_words_keeps_the_attachment_note() {
        let inbox = InjectionBox::default();
        let mut e = entry("a", "mira el PDF");
        e.note = Some("Attached: datasheet.pdf".into());
        inbox.push(e);
        assert!(inbox.edit("a", "mira la página 7 del PDF".into()));
        let ready = inbox.take_ready();
        assert_eq!(
            ready[0].model_text(),
            "mira la página 7 del PDF\n\nAttached: datasheet.pdf"
        );
    }

    #[test]
    fn a_withdrawn_or_delivered_message_cannot_be_edited() {
        let inbox = InjectionBox::default();
        inbox.push(entry("a", "uno"));
        assert!(inbox.remove("a").is_some());
        assert!(!inbox.edit("a", "tarde".into()));
        assert!(!inbox.set_locked("a", true));
    }
}
