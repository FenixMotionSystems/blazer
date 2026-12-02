//! Transient notifications, stacked at the top-right, above everything.
//!
//! The surface that was missing. Until now a modal's transient state went to
//! the chat: arming Ctrl+D in the session picker pushed "No puedes borrar la
//! sesión abierta" as a *system message in the conversation*, where it outlives
//! the modal that caused it and gets persisted to `conversation.jsonl` — and
//! from there uploaded by `/sync push`. A warning about a keypress is not
//! conversation.
//!
//! Modelled on the notification system in Fenix-Simulation-App
//! (`src/shared/css/notifications.css`), adapted to a terminal: the left accent
//! bar, the type-coloured icon and title, the dimmer body and — the part that
//! makes it read as alive — the progress bar that drains with the remaining
//! time. What does not survive the translation is the slide-in transform and
//! the backdrop blur; a cell grid has neither sub-cell motion nor translucency,
//! and faking them costs redraws for nothing.

use std::time::{Duration, Instant};

/// How a toast is coloured and iconed. Same four the reference uses, plus the
/// one it calls `critical`: a notification that does not leave on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
    /// Stays until dismissed. For things that must not scroll past unseen.
    ///
    /// Nothing in the product raises one yet — only the tests build a
    /// `Critical` toast — but the icon, the colour, the "never expires" rule and
    /// `is_persistent` all branch on it, so the kind has to exist before the
    /// notice that needs it.
    #[allow(dead_code)]
    Critical,
}

impl ToastKind {
    /// The glyph in the header.
    ///
    /// Plain Unicode symbols rather than emoji on purpose: emoji are
    /// double-width in some terminals and single in others, and a glyph whose
    /// width the layout cannot predict tears the box it sits in.
    pub fn icon(self) -> &'static str {
        match self {
            ToastKind::Info => "i",
            ToastKind::Success => "✓",
            ToastKind::Warning => "!",
            ToastKind::Error => "✕",
            ToastKind::Critical => "‼",
        }
    }

    /// Whether time alone makes it go away.
    pub fn is_persistent(self) -> bool {
        matches!(self, ToastKind::Critical)
    }

    /// How long a toast of this kind stays when no explicit TTL is given.
    ///
    /// Errors linger: they carry text worth reading twice, and a reader who
    /// looks up a second late should still find it. Success is an
    /// acknowledgement and can be brief.
    pub fn default_ttl(self) -> Duration {
        match self {
            ToastKind::Success => Duration::from_secs(3),
            ToastKind::Info => Duration::from_secs(4),
            ToastKind::Warning => Duration::from_secs(6),
            ToastKind::Error => Duration::from_secs(8),
            ToastKind::Critical => Duration::MAX,
        }
    }
}

/// One notification on screen.
#[derive(Clone, Debug)]
pub struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    /// Short, bold, in the kind's colour. May be empty, in which case the body
    /// carries the whole message and the header shows only the icon.
    pub title: String,
    pub body: String,
    pub born: Instant,
    pub ttl: Duration,
}

impl Toast {
    /// How much of the life is left, 0.0..=1.0, for the progress bar.
    ///
    /// A persistent toast reports a full bar forever rather than a draining
    /// one, because a bar that never empties is a worse lie than no bar.
    pub fn remaining_fraction(&self, now: Instant) -> f32 {
        if self.kind.is_persistent() {
            return 1.0;
        }
        let ttl = self.ttl.as_secs_f32();
        if ttl <= 0.0 {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(self.born).as_secs_f32();
        (1.0 - elapsed / ttl).clamp(0.0, 1.0)
    }

    pub fn is_expired(&self, now: Instant) -> bool {
        !self.kind.is_persistent() && now.saturating_duration_since(self.born) >= self.ttl
    }
}

/// The live stack.
///
/// Deliberately not a `Map` keyed by id like the reference's: ordering is the
/// whole point on screen, and a `Vec` in arrival order renders top-down without
/// a sort on every frame.
#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
}

/// Above this, the oldest non-persistent ones are dropped.
///
/// Three, not the reference's fifty. A browser can scroll a notification
/// column; a terminal cannot, so anything beyond what fits on screen is not a
/// queue, it is invisible. And the arithmetic is unforgiving: a card is five
/// rows plus a gap, so on an ordinary 24-row terminal three already reach row
/// 21. Four would guarantee that the last one is never drawn.
///
/// Persistent ones are never dropped to make room — the point of `Critical` is
/// that it waits.
const MAX_VISIBLE: usize = 3;

impl Toasts {
    /// Push a toast with the kind's default lifetime.
    pub fn push(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> u64 {
        self.push_with_ttl(kind, title, body, kind.default_ttl())
    }

    pub fn push_with_ttl(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        body: impl Into<String>,
        ttl: Duration,
    ) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(Toast {
            id,
            kind,
            title: title.into(),
            body: body.into(),
            born: Instant::now(),
            ttl,
        });
        self.trim();
        id
    }

    /// Replace the body of an existing toast, restarting its clock.
    ///
    /// For the repeated press: arming Ctrl+D twice should refresh one toast,
    /// not stack two identical ones. Returns false when the id is gone, so the
    /// caller can push a new one.
    pub fn refresh(&mut self, id: u64, body: impl Into<String>) -> bool {
        let Some(toast) = self.items.iter_mut().find(|toast| toast.id == id) else {
            return false;
        };
        toast.body = body.into();
        toast.born = Instant::now();
        true
    }

    /// Test-only: Esc reaches `dismiss_newest`; a toast that wants a specific
    /// one gone does not exist yet.
    #[cfg(test)]
    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|toast| toast.id != id);
    }

    /// Drop every toast that time has taken. Called once per frame.
    pub fn expire(&mut self, now: Instant) {
        self.items.retain(|toast| !toast.is_expired(now));
    }

    /// Dismiss the newest toast the user can dismiss, newest first.
    ///
    /// What Esc reaches when no modal is open. Returns whether anything went,
    /// so Esc can fall through to its other meanings when nothing did.
    pub fn dismiss_newest(&mut self) -> bool {
        let Some(index) = self.items.iter().rposition(|_| true) else {
            return false;
        };
        self.items.remove(index);
        true
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Toast> {
        self.items.iter()
    }

    /// Whether anything on screen is counting down.
    ///
    /// The render loop uses it to decide whether it must keep redrawing: a
    /// draining progress bar needs frames, a stack of persistent ones does not.
    pub fn needs_animation(&self) -> bool {
        self.items.iter().any(|toast| !toast.kind.is_persistent())
    }

    fn trim(&mut self) {
        while self.items.len() > MAX_VISIBLE {
            let Some(index) = self
                .items
                .iter()
                .position(|toast| !toast.kind.is_persistent())
            else {
                // Every one of them is persistent. Dropping a Critical to make
                // room would defeat its only purpose, so the stack is allowed
                // to exceed the cap instead; the renderer clips what does not
                // fit.
                break;
            };
            self.items.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_toast_expires_on_its_own_clock() {
        let mut toasts = Toasts::default();
        toasts.push_with_ttl(ToastKind::Info, "t", "b", Duration::from_millis(50));
        let born = Instant::now();

        toasts.expire(born);
        assert!(!toasts.is_empty(), "not yet");

        toasts.expire(born + Duration::from_millis(60));
        assert!(toasts.is_empty(), "gone once the ttl passed");
    }

    #[test]
    fn a_critical_toast_waits_for_the_user() {
        // The whole reason the kind exists: a warning that scrolls away on a
        // timer is a warning nobody read.
        let mut toasts = Toasts::default();
        let id = toasts.push(ToastKind::Critical, "t", "b");

        toasts.expire(Instant::now() + Duration::from_secs(3600));
        assert!(!toasts.is_empty(), "time does not remove it");

        toasts.dismiss(id);
        assert!(toasts.is_empty(), "the user does");
    }

    #[test]
    fn the_progress_bar_drains_but_never_past_empty() {
        let mut toasts = Toasts::default();
        toasts.push_with_ttl(ToastKind::Info, "t", "b", Duration::from_secs(10));
        let toast = toasts.iter().next().unwrap();
        let born = toast.born;

        assert!((toast.remaining_fraction(born) - 1.0).abs() < 0.01);
        assert!((toast.remaining_fraction(born + Duration::from_secs(5)) - 0.5).abs() < 0.05);
        // Clamped: a frame can land after the expiry sweep that would have
        // removed it, and a negative width panics the renderer.
        assert_eq!(
            toast.remaining_fraction(born + Duration::from_secs(99)),
            0.0
        );
    }

    #[test]
    fn a_persistent_toast_shows_a_full_bar_rather_than_a_stuck_one() {
        let mut toasts = Toasts::default();
        toasts.push(ToastKind::Critical, "t", "b");
        let toast = toasts.iter().next().unwrap();

        assert_eq!(
            toast.remaining_fraction(toast.born + Duration::from_secs(3600)),
            1.0
        );
    }

    #[test]
    fn the_stack_is_capped_and_drops_the_oldest() {
        let mut toasts = Toasts::default();
        for i in 0..6 {
            toasts.push(ToastKind::Info, format!("t{i}"), "b");
        }

        assert_eq!(toasts.iter().count(), MAX_VISIBLE);
        assert_eq!(
            toasts.iter().next().unwrap().title,
            "t3",
            "the oldest went, not the newest"
        );
        assert_eq!(
            toasts.iter().last().unwrap().title,
            "t5",
            "the newest is always kept"
        );
    }

    #[test]
    fn trimming_never_evicts_a_critical_one() {
        // A Critical pushed first must survive a burst of ordinary toasts —
        // otherwise the one notification guaranteed to be seen is the one most
        // easily pushed out.
        let mut toasts = Toasts::default();
        toasts.push(ToastKind::Critical, "importante", "b");
        for i in 0..6 {
            toasts.push(ToastKind::Info, format!("t{i}"), "b");
        }

        assert!(
            toasts.iter().any(|toast| toast.kind == ToastKind::Critical),
            "the critical one is still there"
        );
    }

    #[test]
    fn refreshing_restarts_the_clock_instead_of_stacking_a_twin() {
        // Pressing Ctrl+D twice is one message being re-armed, not two events.
        let mut toasts = Toasts::default();
        let id = toasts.push_with_ttl(
            ToastKind::Warning,
            "Borrar sesión",
            "primera",
            Duration::from_millis(50),
        );
        let first_born = toasts.iter().next().unwrap().born;

        assert!(toasts.refresh(id, "segunda"));

        assert_eq!(toasts.iter().count(), 1);
        let toast = toasts.iter().next().unwrap();
        assert_eq!(toast.body, "segunda");
        assert!(toast.born >= first_born, "the clock restarted");
    }

    #[test]
    fn refreshing_a_toast_that_already_left_reports_it() {
        let mut toasts = Toasts::default();
        let id = toasts.push_with_ttl(ToastKind::Info, "t", "b", Duration::from_millis(1));
        toasts.expire(Instant::now() + Duration::from_secs(1));

        assert!(
            !toasts.refresh(id, "nuevo"),
            "so the caller knows to push a fresh one"
        );
    }

    #[test]
    fn escape_takes_the_newest_first() {
        let mut toasts = Toasts::default();
        toasts.push(ToastKind::Info, "vieja", "b");
        toasts.push(ToastKind::Info, "nueva", "b");

        assert!(toasts.dismiss_newest());

        assert_eq!(toasts.iter().count(), 1);
        assert_eq!(toasts.iter().next().unwrap().title, "vieja");
    }

    #[test]
    fn escape_on_an_empty_stack_says_it_did_nothing() {
        // So the key can fall through to its other meanings instead of being
        // swallowed by a system with nothing to show.
        let mut toasts = Toasts::default();
        assert!(!toasts.dismiss_newest());
    }

    #[test]
    fn only_a_draining_toast_asks_for_frames() {
        let mut toasts = Toasts::default();
        assert!(!toasts.needs_animation(), "nothing on screen");

        toasts.push(ToastKind::Critical, "t", "b");
        assert!(
            !toasts.needs_animation(),
            "a persistent toast is a still image"
        );

        toasts.push(ToastKind::Info, "t", "b");
        assert!(toasts.needs_animation(), "this one has a bar to drain");
    }
}
