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
}

#[derive(Debug, Default)]
pub struct InjectionBox {
    entries: Mutex<Vec<PendingInjection>>,
}

impl PendingInjection {
    /// The text the model receives: the words, then the attachment note.
    pub fn model_text(&self) -> String {
        match self.note.as_deref() {
            Some(note) if self.text.trim().is_empty() => {
                format!("Please inspect the uploaded attachment(s) for this turn.\n\n{note}")
            }
            Some(note) => format!("{}\n\n{}", self.text, note),
            None if self.text.trim().is_empty() && !self.images.is_empty() => {
                "Look at the attached image(s).".to_string()
            }
            None => self.text.clone(),
        }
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

    pub fn remove(&self, id: &str) -> Option<PendingInjection> {
        let mut entries = self.lock_entries();
        let at = entries.iter().position(|e| e.id == id)?;
        Some(entries.remove(at))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.lock_entries().iter().any(|e| e.id == id)
    }

    /// Everything ready to be read, in send order. Locked messages stay.
    pub fn take_ready(&self) -> Vec<PendingInjection> {
        let mut entries = self.lock_entries();
        let (ready, held): (Vec<_>, Vec<_>) = entries.drain(..).partition(|e| !e.locked);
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
        }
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
