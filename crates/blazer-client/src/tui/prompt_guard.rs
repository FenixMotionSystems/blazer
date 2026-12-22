//! Who owns the keyboard while an approval or `ask_user` prompt is on screen.
//!
//! A prompt that appears while somebody is writing a message used to take the
//! very next key: the "1" of a sentence approved a tool, or the answer jumped
//! to another option. The rule here is the one a person expects: a prompt that
//! interrupts typing waits until the typing stops, and while it waits every key
//! belongs to the message.
//!
//! The state is three facts — when the last key arrived, which prompt is on
//! screen and when it appeared, and which prompt (by identity) already has the
//! keyboard. `observe` is the frame tick, `take_key` is one keystroke, and both
//! are driven by the caller's clock so a test can replay a whole sequence
//! without a terminal or a real clock.

use super::modals::AppModal;
use super::App;
use std::time::{Duration, Instant};

/// How long the hands must be off the keys before a prompt that appeared
/// mid-sentence takes the keyboard.
///
/// Was 500 ms and is not enough. A person typing a message does not pause for
/// half a second at a keystroke often enough for the prompt to catch them
/// between words, so they kept approving with a keystroke they meant for the
/// message. Two seconds is past the gap between any two words in a sentence
/// somebody is actively typing.
pub(super) const PROMPT_QUIET: Duration = Duration::from_secs(2);

/// The prompt currently on screen, and when it appeared.
#[derive(Debug, Clone, Default)]
pub(super) struct PromptGuard {
    /// Identity of the prompt on screen: `approval:<tool call id>` or
    /// `question:<the question>`. Two prompts are the same prompt only if this
    /// matches, so a queue that hands the screen from one approval to the next
    /// does not inherit the first one's arming.
    pending: Option<String>,
    /// Identity of the prompt that already has the keyboard. Never `true` for
    /// life: it names one prompt, and disappears with it.
    armed: Option<String>,
    /// When the last key arrived.
    last_key: Option<Instant>,
}

impl PromptGuard {
    /// A key arrived: remember it, and keep whatever arming the current prompt
    /// already earned (recomputing per key is what made an armed prompt disarm
    /// and arrows move the selection twice).
    pub(super) fn take_key(&mut self, now: Instant) {
        self.last_key = Some(now);
    }

    /// The frame tick: what prompt is on screen right now, if any.
    ///
    /// A prompt is born armed only if the hands had been quiet for `PROMPT_QUIET`
    /// when it appeared; anything else waits until they have been quiet that
    /// long, measured from the last key — not from when the prompt showed up,
    /// which released it mid-sentence. The same question answers both at birth
    /// and later, because the clock is the last key either way.
    pub(super) fn observe(&mut self, pending: Option<&str>, now: Instant) {
        let Some(id) = pending else {
            self.pending = None;
            self.armed = None;
            return;
        };
        if self.pending.as_deref() != Some(id) {
            self.pending = Some(id.to_string());
            // A prompt is armed only for itself.
            self.armed = None;
        }
        if self.armed.as_deref() != Some(id) && self.quiet(now) {
            self.armed = Some(id.to_string());
        }
    }

    fn quiet(&self, now: Instant) -> bool {
        self.last_key
            .map_or(true, |key| now.saturating_duration_since(key) >= PROMPT_QUIET)
    }

    /// Does the prompt own the keyboard?
    pub(super) fn takes_key(&self) -> bool {
        match (&self.armed, &self.pending) {
            (Some(armed), Some(pending)) => armed == pending,
            _ => false,
        }
    }

    /// Is there a prompt on screen that has not been given the keyboard yet?
    ///
    /// This is what the "finish typing" look is drawn from — not from who gets
    /// the next key. A question being answered in the composer does not take
    /// keys either, but it is not waiting for anything: the person is in the
    /// middle of answering it.
    pub(super) fn is_waiting(&self) -> bool {
        self.pending.is_some() && !self.takes_key()
    }

    /// Hand the keyboard to the prompt now, whatever the clock says. Returns
    /// true when that changed something, so the caller can redraw.
    pub(super) fn force_arm(&mut self) -> bool {
        let Some(pending) = self.pending.clone() else {
            return false;
        };
        let changed = !self.takes_key();
        self.armed = Some(pending);
        changed
    }
}

impl App {
    /// Identity of the approval or `ask_user` prompt on screen, if any.
    ///
    /// An approval is identified by its tool call; a question by its text,
    /// which is the only identity it carries.
    pub(super) fn pending_prompt_id(&self) -> Option<String> {
        // The generation card is a prompt of its own: it covers the chat, and
        // an Enter meant for the message being typed must not approve it.
        if let Some(AppModal::GenerationApproval(card)) = self.modal.as_ref() {
            return Some(format!("generation:{}", card.tool_id));
        }
        let session = self.active_session()?;
        if let Some(approval) = session.pending_approvals.first() {
            return Some(format!("approval:{}", approval.id));
        }
        session
            .pending_user_question
            .as_ref()
            .map(|question| format!("question:{}", question.question))
    }

    /// One keystroke reached the loop, whatever the input layer made of it.
    ///
    /// Called before the key is dispatched or the action is applied: the
    /// prompt has to see the previous key's time when it decides whether it
    /// was born mid-sentence. A paste and a line break are keystrokes too —
    /// they used to leave this clock at the last typed character, so a
    /// permission that appeared right after a paste was born armed and the
    /// next Enter approved a tool (review of lot 61, A1).
    pub(super) fn note_key_for_prompt_guard(&mut self, now: Instant) {
        let prompt_id = self.pending_prompt_id();
        self.prompt_guard.observe(prompt_id.as_deref(), now);
        self.prompt_guard.take_key(now);
    }

    /// The one question every key branch asks: may the prompt act on this key?
    ///
    /// A question being answered in the composer is not the prompt taking the
    /// keyboard — there the composer IS the answer, so Enter sends it and the
    /// arrows move its cursor.
    pub(super) fn prompt_has_keyboard(&self) -> bool {
        if !self.prompt_guard.takes_key() {
            return false;
        }
        !self
            .active_session()
            .and_then(|session| session.pending_user_question.as_ref())
            .is_some_and(|question| question.freeform_active)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Replay {
        guard: PromptGuard,
        t0: Instant,
    }

    impl Replay {
        fn new() -> Self {
            Self {
                guard: PromptGuard::default(),
                t0: Instant::now(),
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }

        /// One keystroke at `ms`.
        fn key(&mut self, ms: u64) -> &mut Self {
            let at = self.at(ms);
            self.guard.take_key(at);
            self
        }

        /// One frame at `ms`, with `prompt` on screen (or none).
        fn frame(&mut self, ms: u64, prompt: Option<&str>) -> &mut Self {
            let at = self.at(ms);
            self.guard.observe(prompt, at);
            self
        }

        fn owns_keyboard(&self) -> bool {
            self.guard.takes_key()
        }
    }

    /// The report: a key, then a prompt 80 ms later, then the next key of the
    /// sentence. That key is the message's, not the prompt's.
    #[test]
    fn a_prompt_that_appears_right_after_a_key_does_not_get_the_next_one() {
        let mut r = Replay::new();
        r.key(0).frame(80, Some("approval:a1"));
        assert!(
            !r.owns_keyboard(),
            "80 ms of silence is not the person stopping"
        );
        // The frame after the prompt ticked passes, then the next key lands.
        r.frame(100, Some("approval:a1")).key(100);
        r.frame(101, Some("approval:a1"));
        assert!(
            !r.owns_keyboard(),
            "the key 100 ms after the prompt belongs to the message"
        );
    }

    /// Answering one approval and getting the next one straight from the queue
    /// is a new prompt: it must not inherit the arming of the one just
    /// answered, and a person still typing must keep the keyboard.
    #[test]
    fn a_prompt_that_replaces_another_starts_from_zero() {
        let mut r = Replay::new();
        // Nobody typing: this one is live at once.
        r.frame(0, Some("approval:a1")).frame(10, Some("approval:a1"));
        assert!(r.owns_keyboard(), "nobody was typing: no delay to pay");

        // They answer it and keep typing; the next approval of the queue takes
        // the screen in the same frame, no gap in between.
        r.key(1000).frame(1000, Some("approval:a2"));
        assert!(
            !r.owns_keyboard(),
            "a fresh prompt must not inherit the answered one's arming"
        );
        r.key(1100).frame(1500, Some("approval:a2"));
        assert!(!r.owns_keyboard(), "they are still typing");
    }

    /// The common case: nobody was typing, so nothing to wait for.
    #[test]
    fn a_prompt_while_nobody_types_is_live_at_once() {
        let mut r = Replay::new();
        r.key(0).frame(3000, Some("question:¿sigo?"));
        assert!(
            r.owns_keyboard(),
            "three seconds without a key is not somebody typing"
        );
    }

    /// Typing, then silence: it arms itself with no key at all.
    #[test]
    fn two_seconds_of_quiet_release_the_prompt_on_its_own() {
        let mut r = Replay::new();
        r.key(0).frame(100, Some("question:¿sigo?"));
        assert!(!r.owns_keyboard());
        r.frame(1999, Some("question:¿sigo?"));
        assert!(!r.owns_keyboard(), "a hair short of two seconds");
        r.frame(2000, Some("question:¿sigo?"));
        assert!(
            r.owns_keyboard(),
            "two seconds of silence release it with no keypress"
        );
    }

    /// Once it has the keyboard, moving through the options does not hand it
    /// back — that is what made one arrow move the selection and the next one
    /// move it again.
    #[test]
    fn arming_survives_the_next_keystrokes() {
        let mut r = Replay::new();
        r.key(0).frame(3000, Some("approval:a1"));
        assert!(r.owns_keyboard());
        r.key(3100);
        r.frame(3101, Some("approval:a1"));
        r.key(3150);
        r.frame(3151, Some("approval:a1"));
        assert!(r.owns_keyboard(), "arrows keep the prompt armed");
    }

    /// A prompt that disappears takes its arming with it: the next one is a
    /// different prompt even if nothing else changed.
    #[test]
    fn answering_a_prompt_disarms_it() {
        let mut r = Replay::new();
        r.frame(0, Some("question:¿sigo?")).frame(10, Some("question:¿sigo?"));
        assert!(r.owns_keyboard());
        r.frame(20, None);
        assert!(!r.owns_keyboard());
        // The same question asked again later is a new prompt: with a key just
        // before it, it waits.
        r.key(1000).frame(1050, Some("question:¿sigo?"));
        assert!(!r.owns_keyboard());
    }

    /// "Waiting" is what the dimmed look is drawn from: a prompt on screen
    /// that the guard has not released. No prompt is not waiting, and neither
    /// is one that already has the keyboard — whatever the composer is doing.
    #[test]
    fn only_an_unreleased_prompt_counts_as_waiting() {
        let mut r = Replay::new();
        assert!(!r.guard.is_waiting(), "nothing on screen");
        // Interrupted mid-sentence: on screen and held back.
        r.key(0).frame(80, Some("approval:call_1"));
        assert!(r.guard.is_waiting());
        // Two quiet seconds later it has the keyboard and stops waiting.
        r.frame(2100, Some("approval:call_1"));
        assert!(!r.guard.is_waiting());
        // Answered: gone, so nothing waits.
        r.frame(2200, None);
        assert!(!r.guard.is_waiting());
    }
}
