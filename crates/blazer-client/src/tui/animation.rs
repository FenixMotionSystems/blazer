//! Time-based animation primitives for the TUI (no extra deps — just
//! `std::time::Instant`, `lerp_rgb` and easing math).
//!
//! Everything here is driven by wall-clock time, never by frame counts, so
//! effect speed is independent of the redraw rate. The run loop asks
//! [`App::wants_animation_frame`] each tick; while any animation source is
//! active it redraws at ~25 fps, otherwise it falls back to the idle 1 Hz
//! behavior (see run_loop.rs).

use super::*;
use std::time::{Duration, Instant};

/// Redraw budget while any animation is active (~25 fps).
pub(crate) const ANIM_FRAME_MS: u64 = 40;
/// Redraw budget while the interface is only WAITING (~4 fps): a tool running,
/// the model thinking with no text arriving.
///
/// 25 fps here bought nothing. The only things alive in that state are a
/// four-glyph spinner and a slow brightness pulse, and neither reads better at
/// 25 than at 4 — but every frame still costs a full repaint, which on a
/// Windows console is much more than the 1 ms a Linux frame costs. Measured on
/// Windows 12-11: 1,033 s of CPU in 3.5 h, almost all of it waiting on a
/// `cargo test`.
pub(crate) const WAITING_FRAME_MS: u64 = 250;
/// How recently text must have arrived for the interface to count as
/// "streaming". Text arrives in bursts; a gap longer than a couple of frames
/// means the model went quiet or a tool took over, which is waiting, not
/// animating.
pub(crate) const STREAM_ACTIVITY_WINDOW: Duration = Duration::from_millis(500);

/// What the interface needs frames for right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameNeed {
    /// Something has to move smoothly: text arriving, a scroll easing, a
    /// tool's success flash, a toast draining. ~25 fps.
    Animation,
    /// Only an in-progress indicator is alive — a spinner, a pulse. ~4 fps.
    Waiting,
    /// Nothing animates: frames come from input and the 1 Hz clock.
    Idle,
}
/// Smooth-scroll easing duration. P4a makes this adaptive to the delta
/// magnitude (see `scroll_anim_duration`); this constant is the default
/// fallback when no delta is known yet (e.g. tests use it to wait for
/// "end of animation").
#[allow(dead_code)]
pub(crate) const SCROLL_ANIM_DUR: Duration = Duration::from_millis(180);
/// Easing used by the smooth-scroll animation. P4c moved from cubic to
/// quad: the cubic concentrated too much motion at the start, producing
/// a perceptible "thump" then a long tail. Quad spreads the motion more
/// evenly across the duration so a 3-line nudge doesn't read as
/// "pause-jump-pause".
pub(crate) const SCROLL_EASING: ScrollEasing = ScrollEasing::Quad;
/// Green flash on a freshly succeeded tool before it settles.
pub(crate) const TOOL_FLASH_DUR: Duration = Duration::from_millis(300);
/// Brightness pulse period for a running tool's status icon.
///
/// 2.4 s, not 1.2: a pulse that only gets four samples a second (the waiting
/// frame budget, `WAITING_FRAME_MS`) needs a long period to read as breathing
/// instead of as steps. ~10 samples per cycle is enough.
pub(crate) const TOOL_PULSE_PERIOD_SECS: f32 = 2.4;
/// Step (ms) between spinner frames for a running tool. Matched to
/// `WAITING_FRAME_MS` on purpose: while waiting, each frame advances exactly
/// one glyph, so the rotation is even instead of skipping a glyph now and then.
/// A full revolution takes 1 s.
pub(crate) const TOOL_SPINNER_STEP_MS: u64 = 250;
/// 4-frame half-circle spinner used for running tools. Brightness pulses
/// independently of the rotation; both together make the running state
/// unmistakable.
pub(crate) const TOOL_SPINNER: [&str; 4] = ["\u{25d0}", "\u{25d3}", "\u{25d1}", "\u{25d2}"];
/// Shimmer sweep period over the streaming "Blazer" label.
pub(crate) const SHIMMER_PERIOD_MS: u64 = 1400;
/// Shimmer/sweep window width, in characters.
pub(crate) const SHIMMER_WINDOW: usize = 3;
/// `/matrix` easter egg duration.
pub(crate) const MATRIX_DUR: Duration = Duration::from_secs(2);
/// Top-bar badge brightness sweep after a long response completes.
pub(crate) const BADGE_SWEEP_DUR: Duration = Duration::from_millis(900);
/// P8 — brand-badge "party mode" duration. While the badge is in
/// this window after a click, the gradient rotates through the
/// theme's accent stops instead of the standard primary→secondary.
pub(crate) const BADGE_PARTY_DUR: Duration = Duration::from_millis(1500);
/// P8 — window in which 5 badge clicks drop the user into the
/// Matrix rain. The plan asks for "5 clicks en <2s".
pub(crate) const BRAND_BADGE_COMBO_WINDOW: Duration = Duration::from_millis(2000);

/// Ease-out cubic: fast start, gentle landing. `t` is clamped to [0, 1].
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

/// Ease-out quadratic: gentler than cubic, used by smooth scroll. The
/// cubic concentrates the motion in the first half of the duration, which
/// made small wheel nudges feel like a "thump" + a long tail; quad
/// distributes the motion more evenly across the duration.
pub fn ease_out_quad(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u
}

/// Easing curves available to the smooth-scroll animation. Per P4c the
/// scroll uses Quad; Cubic is kept as a fallback for callers that want
/// the original ease-out shape.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ScrollEasing {
    /// Original ease-out cubic (kept for callers that want it).
    #[allow(dead_code)]
    Cubic,
    /// Ease-out quadratic — what smooth scroll actually uses (P4c).
    Quad,
}

fn ease_for(e: ScrollEasing, t: f32) -> f32 {
    match e {
        ScrollEasing::Cubic => ease_out_cubic(t),
        ScrollEasing::Quad => ease_out_quad(t),
    }
}

/// Pick a smooth-scroll duration for a delta. Small wheel ticks (≤4 lines)
/// get the shortest duration (90ms) so 3 lines read as a snappy nudge
/// instead of a stutter; medium ticks land at 150ms; page-sized jumps
/// (PgUp/PgDn, ≥16 lines) get the longest 220ms so the user has time to
/// track the motion. Mirrors the principle that duration should scale
/// with the magnitude of the change.
pub(crate) fn scroll_anim_duration(delta: f64) -> Duration {
    let abs = delta.abs() as u64;
    if abs <= 4 {
        Duration::from_millis(90)
    } else if abs <= 15 {
        Duration::from_millis(150)
    } else {
        Duration::from_millis(220)
    }
}

/// Sine oscillation in [0, 1] with the given period, from elapsed seconds.
pub fn pulse(elapsed_secs: f32, period_secs: f32) -> f32 {
    if period_secs <= 0.0 {
        return 0.0;
    }
    (elapsed_secs / period_secs * std::f32::consts::TAU).sin() * 0.5 + 0.5
}

/// Highlight factor in [0, 1] for the character at `index` when a brightness
/// window of `window` chars is centered at `pos` (fractional char units, may
/// be negative or past the end). Triangular falloff: 1 at the center, 0 at
/// `window` chars away.
pub fn sweep_highlight(index: usize, pos: f32, window: usize) -> f32 {
    let w = window.max(1) as f32;
    let d = (index as f32 - pos).abs();
    if d >= w {
        0.0
    } else {
        1.0 - d / w
    }
}

/// Window center for a LEFT→RIGHT looping sweep over `len` chars: the window
/// enters fully off-screen left and exits fully off-screen right each period.
pub fn looping_sweep_pos(len: usize, window: usize, elapsed_ms: u64, period_ms: u64) -> f32 {
    if period_ms == 0 {
        return 0.0;
    }
    let span = (len + 2 * window.max(1)) as f32;
    let phase = (elapsed_ms % period_ms) as f32 / period_ms as f32;
    phase * span - window.max(1) as f32
}

/// Window center for a SINGLE left→right pass over `len` chars. Returns
/// `None` once the pass is over (caller stops animating).
pub fn single_sweep_pos(
    len: usize,
    window: usize,
    elapsed: Duration,
    dur: Duration,
) -> Option<f32> {
    if dur.is_zero() || elapsed >= dur {
        return None;
    }
    let w = window.max(1);
    let span = (len + 2 * w) as f32;
    let phase = elapsed.as_secs_f32() / dur.as_secs_f32();
    Some(phase * span - w as f32)
}

/// In-flight smooth-scroll animation for one session's transcript. The
/// render keeps consuming the plain integer `scroll_offset`; the run loop
/// calls [`App::tick_smooth_scroll`] every tick to write the eased value
/// into it until the target is reached.
#[derive(Clone, Debug)]
pub(crate) struct ScrollAnim {
    /// Session this animation belongs to — dropped if the user switches away.
    pub session_id: String,
    pub from: f64,
    pub to: f64,
    pub started: Instant,
    pub duration: Duration,
    /// Easing curve (P4c — Quad for the smooth scroll, others kept Cubic).
    pub easing: ScrollEasing,
}

impl ScrollAnim {
    /// Eased value at `now` (may overshoot nothing: ease-out is monotonic).
    pub fn value(&self, now: Instant) -> f64 {
        let t = self.progress(now);
        self.from + (self.to - self.from) * ease_for(self.easing, t) as f64
    }

    pub fn progress(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32())
            .clamp(0.0, 1.0)
    }

    pub fn is_done(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }
}

impl App {
    /// Aggregate of every active animation source. While true, the run loop
    /// redraws at ~25 fps; when false it keeps the power-saving idle pacing
    /// (event-driven + 1 Hz clock tick). Mirrors the splash precedent, which
    /// forces redraws while `!startup_complete`.
    /// A frame number derived from the clock, for effects that want to count
    /// frames rather than do easing math.
    ///
    /// `frame_count` is NOT this. It counts iterations of the run loop, and the
    /// run loop iterates once per event as well as once per timeout — so at
    /// rest it advances about four times a second and while the mouse is moving
    /// it advances as fast as the terminal reports movement, which is easily
    /// twenty times quicker. Anything phrased as `frame_count % n` therefore
    /// ran at the speed of the user's hand: the splash rain fell faster and the
    /// cursor blinked faster whenever the pointer crossed the window.
    ///
    /// This advances once per `ANIM_FRAME_MS` of real time and nothing else,
    /// which is what the rest of this module already promised at the top of the
    /// file.
    pub(crate) fn anim_frame(&self) -> u64 {
        self.anim_elapsed().as_millis() as u64 / ANIM_FRAME_MS
    }

    /// The same clock, for an effect that keeps its own pace.
    pub(crate) fn anim_elapsed(&self) -> Duration {
        Instant::now().saturating_duration_since(self.anim_epoch)
    }

    /// What `wants_animation_frame` used to be, decided in one place with the
    /// reason attached: see `FrameNeed`.
    pub(crate) fn animation_need(&self) -> FrameNeed {
        self.animation_need_at(Instant::now())
    }

    pub(crate) fn animation_need_at(&self, now: Instant) -> FrameNeed {
        if !self.startup_complete {
            return FrameNeed::Animation;
        }
        // A countdown on screen has to keep up with the clock, and the frame
        // that erases it has to be drawn at the moment it expires: "waiting for
        // the provider: N s" and the two-key exit prompt are both read as a
        // number that moves. Four frames a second is enough for a number in
        // whole seconds, and nothing else keeps those current now that the Idle
        // budget no longer draws to see whether anything changed.
        if self.countdown_is_live_at(now) {
            return FrameNeed::Waiting;
        }
        if self.scroll_anim.is_some() {
            return FrameNeed::Animation;
        }
        if self.selection_autoscroll.is_some() {
            return FrameNeed::Animation;
        }
        if self.scrollbar_arrow_repeat.is_some() {
            return FrameNeed::Animation;
        }
        // A draining progress bar is an animation. Without this the bar would
        // only move on the idle 1s redraw, which on a 3s toast is three visible
        // jumps — and the toast could outlive its TTL until something else
        // asked for a frame.
        if self.toasts.needs_animation() {
            return FrameNeed::Animation;
        }
        if self
            .matrix_started
            .is_some_and(|t| t.elapsed() < MATRIX_DUR)
        {
            return FrameNeed::Animation;
        }
        if self
            .badge_sweep_started
            .is_some_and(|t| t.elapsed() < BADGE_SWEEP_DUR)
        {
            return FrameNeed::Animation;
        }
        let Some(s) = self.active_session() else {
            return FrameNeed::Idle;
        };
        // The one thing that genuinely needs 25 fps: the text and its shimmer
        // landing on screen. It is also what makes a burst of tokens look like
        // typing instead of a stutter.
        // A dictation paints its level meter while the microphone is open: four
        // frames a second would make the bars jump, so this is the animation
        // rate and not the waiting one.
        if self.dictation.is_on() {
            return FrameNeed::Animation;
        }
        if self.text_arriving_at(now) {
            return FrameNeed::Animation;
        }
        // Success flash on recently completed tools: short, and it must be
        // seen, so it keeps the fast budget.
        if s.tool_completed_at
            .values()
            .any(|t| t.elapsed() < TOOL_FLASH_DUR)
        {
            return FrameNeed::Animation;
        }
        // Everything else that is alive while a turn runs is an indicator:
        // the input title's spinner, the running tool's spinner and pulse, the
        // status bar's pulse, the compaction spinner. Four frames a second
        // keeps them moving, and both pulses have had their periods stretched
        // (TOOL_SPINNER_STEP_MS, TOOL_PULSE_PERIOD_SECS) so they read as steady
        // at that rate instead of stepping.
        let running_tool = s.streaming_response.as_ref().is_some_and(|st| {
            st.tool_results
                .iter()
                .any(|t| matches!(t.status, ToolStatus::Running { .. }))
        }) || s.messages.last().is_some_and(|m| {
            m.tools
                .iter()
                .any(|t| matches!(t.status, ToolStatus::Running { .. }))
        });
        if s.is_agent_running || s.compacting_since.is_some() || running_tool {
            return FrameNeed::Waiting;
        }
        FrameNeed::Idle
    }

    /// Whether any animation source is alive. Only the tests ask this yes/no
    /// question now; every real call site reads `animation_need`, which is
    /// where the decision lives.
    #[cfg(test)]
    pub(crate) fn wants_animation_frame(&self) -> bool {
        self.animation_need() != FrameNeed::Idle
    }

    /// The model's text grew. Called from the message handler so the frame
    /// budget can tell "typing" from "thinking".
    pub(crate) fn note_stream_text(&mut self) {
        self.last_stream_text_at = Some(Instant::now());
    }

    /// Text landed in the last few hundred milliseconds: the only thing that
    /// earns the fast budget.
    ///
    /// Read by the run loop, which used to ask a different question — whether a
    /// `streaming_response` object existed — and paid ten frames a second for
    /// the answer. The object outlives the stream it describes (a turn parked
    /// on an approval, a stream that ended without its placeholder being
    /// cleared), so a window like that never came back to rest: lote 39
    /// measured 1.5 % of a core where resting costs 0.5 %, and the transcript
    /// had nothing to do with it.
    pub(crate) fn text_arriving(&self) -> bool {
        self.text_arriving_at(Instant::now())
    }

    pub(crate) fn text_arriving_at(&self, now: Instant) -> bool {
        self.last_stream_text_at
            .is_some_and(|at| now.saturating_duration_since(at) < STREAM_ACTIVITY_WINDOW)
    }

    /// The nearest instant at which something the interface spells out has to
    /// change on its own: the "waiting for the provider: N s" countdown or the
    /// two-key exit prompt's deadline.
    pub(crate) fn countdown_until(&self) -> Option<Instant> {
        let wait = self.active_session().and_then(|s| s.provider_wait_until);
        match (wait, self.exit_prompt_until) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn countdown_is_live_at(&self, now: Instant) -> bool {
        self.countdown_until().is_some_and(|until| until > now)
    }

    /// Whether a countdown is on screen right now. The run loop watches this
    /// one, so the frame that erases a finished countdown is drawn.
    pub(crate) fn countdown_is_live(&self) -> bool {
        self.countdown_is_live_at(Instant::now())
    }

    /// Smooth-scroll request for the chat transcript, in wrapped lines
    /// (negative = up). Instant fallbacks: modals keep their own immediate
    /// scrolling, and with no rendered frame yet there's nothing to ease.
    /// Repeated wheel ticks retarget the in-flight animation instead of
    /// restarting it, and the target is clamped to [0, max_scroll].
    pub(crate) fn smooth_scroll_lines(&mut self, delta: isize) {
        self.smooth_scroll_lines_at(delta, Instant::now());
    }

    fn smooth_scroll_lines_at(&mut self, delta: isize, now: Instant) {
        if delta == 0 || self.modal.is_some() {
            return;
        }
        let Some(area) = self.scroll_area else {
            // No frame rendered yet: nothing to animate from/to.
            if delta < 0 {
                self.scroll_up_by((-delta) as usize);
            } else {
                self.scroll_down_by(delta as usize);
            }
            return;
        };
        let max = area.max_scroll as f64;
        let current = self.active_session().map_or(0.0, |s| {
            if s.scroll_offset == usize::MAX {
                max
            } else {
                (s.scroll_offset as f64).min(max)
            }
        });

        // P4b — coalesce bursts. If the in-flight animation has already
        // done most of its work (progress > 50%) we keep its `from` and
        // `started` and only move `to` + update the duration to fit the
        // new delta. That avoids the easing curve snapping back to its
        // slow-start region on every wheel tick. The visual position
        // changes a little when `to` moves, but it's the same order as
        // the easing contribution of the delta and reads as
        // "intentional acceleration".
        let session_id = self.active_session_id.clone().unwrap_or_default();
        let in_flight = self
            .scroll_anim
            .as_ref()
            .filter(|a| a.session_id == session_id && !a.is_done(now))
            .cloned();
        let coalesce = matches!(&in_flight, Some(a) if a.progress(now) > 0.5);
        let (from, base_target) = match &in_flight {
            Some(a) if a.progress(now) > 0.5 => (a.from, a.to),
            Some(a) => (a.value(now), a.to),
            None => (current, current),
        };
        let to = (base_target + delta as f64).clamp(0.0, max);
        if (to - from).abs() < 0.5 {
            self.scroll_anim = None;
            self.set_scroll_offset_snapping(to);
            return;
        }
        // P4a — duration scales with delta magnitude so a 3-line nudge
        // doesn't read as a stutter and a page jump doesn't blink past
        // the user. P4c — easing is Quad (gentler than the old Cubic).
        let duration = if coalesce {
            // Keep the in-flight timing when we just move `to` — the
            // duration is still appropriate for the original delta.
            in_flight.as_ref().unwrap().duration
        } else {
            scroll_anim_duration(to - from)
        };
        let started = if coalesce {
            in_flight.as_ref().unwrap().started
        } else {
            now
        };
        self.scroll_anim = Some(ScrollAnim {
            session_id,
            from,
            to,
            started,
            duration,
            easing: SCROLL_EASING,
        });
    }

    /// Advance the in-flight smooth scroll: writes the eased value into the
    /// active session's `scroll_offset`. No-op when there is no animation.
    pub(crate) fn tick_smooth_scroll(&mut self) {
        self.tick_smooth_scroll_at(Instant::now());
    }

    fn tick_smooth_scroll_at(&mut self, now: Instant) {
        let Some(anim) = self.scroll_anim.clone() else {
            return;
        };
        if self.active_session_id.as_deref() != Some(anim.session_id.as_str()) {
            self.scroll_anim = None;
            return;
        }
        if anim.is_done(now) {
            self.scroll_anim = None;
            self.set_scroll_offset_snapping(anim.to);
            return;
        }
        let value = anim.value(now).round() as usize;
        if let Some(s) = self.active_session_mut() {
            s.scroll_offset = value;
        }
    }

    /// Final landing for a smooth scroll: hitting the bottom re-pins the
    /// transcript (`usize::MAX`) so streaming keeps following new content;
    /// anything else is a plain clamped offset.
    fn set_scroll_offset_snapping(&mut self, value: f64) {
        let at_bottom = self
            .scroll_area
            .is_some_and(|a| value >= a.max_scroll as f64);
        if let Some(s) = self.active_session_mut() {
            s.scroll_offset = if at_bottom {
                usize::MAX
            } else {
                value as usize
            };
        }
    }

    /// Cancel any in-flight smooth scroll. Called by every code path that
    /// writes `scroll_offset` directly (pin-to-bottom, scrollbar clicks,
    /// keyboard line scrolls) so the animation never fights them.
    pub(crate) fn cancel_smooth_scroll(&mut self) {
        self.scroll_anim = None;
    }
}

#[cfg(test)]
mod frame_budget_tests {
    use super::*;
    use crate::tui::run_loop::should_draw_now;
    use std::time::Duration;

    fn running_app() -> App {
        let mut app = App::default();
        app.startup_complete = true;
        app.active_session_mut().unwrap().is_agent_running = true;
        app
    }

    /// The report: a `cargo test` of five minutes only moves an indicator, and
    /// the TUI repainted 25 times a second for all of it. With the agent
    /// running and no text arriving, the budget is the waiting one.
    #[test]
    fn a_running_agent_without_text_asks_for_the_slow_rate() {
        let app = running_app();
        assert_eq!(app.animation_need(), FrameNeed::Waiting);
    }

    /// Text arriving is the one thing that genuinely needs 25 fps.
    #[test]
    fn text_arriving_asks_for_the_fast_rate() {
        let mut app = running_app();
        app.note_stream_text();
        assert_eq!(app.animation_need(), FrameNeed::Animation);
    }

    /// The text stopped landing 2 s ago: back to the waiting rate. Without
    /// this, one token would keep the fast budget for the rest of the turn.
    #[test]
    fn text_that_stopped_arriving_goes_back_to_the_slow_rate() {
        let mut app = running_app();
        app.last_stream_text_at = Some(Instant::now() - Duration::from_secs(2));
        assert_eq!(app.animation_need(), FrameNeed::Waiting);
    }

    /// A sub-agent's chunks arrive through the same handler; the main screen
    /// shows their panels live, so they count as text arriving too.
    #[test]
    fn a_chunk_from_the_agent_marks_text_as_arriving() {
        let mut app = running_app();
        let id = app.active_session_id.clone().unwrap();
        app.handle_session_agent_message(
            &id,
            blazer_core::AgentMessage::ResponseChunk("hola".into()),
        );
        assert_eq!(app.animation_need(), FrameNeed::Animation);
    }

    /// A finished tool's green flash is short and must be seen: it keeps the
    /// fast budget even with no text.
    #[test]
    fn a_fresh_tool_flash_still_asks_for_the_fast_rate() {
        let mut app = running_app();
        app.active_session_mut()
            .unwrap()
            .tool_completed_at
            .insert("tool-1".into(), Instant::now());
        assert_eq!(app.animation_need(), FrameNeed::Animation);
    }

    /// The waiting budget must not delay what the person typed: a keystroke
    /// draws at the input cap, not every quarter of a second.
    #[test]
    fn a_key_redraws_immediately_even_at_the_waiting_rate() {
        let need = FrameNeed::Waiting;
        assert!(
            should_draw_now(need, true, false, Duration::from_millis(16)),
            "a key 16 ms after the last frame must draw"
        );
        assert!(
            !should_draw_now(need, true, false, Duration::from_millis(10)),
            "the 60 fps input cap still applies"
        );
        assert!(
            !should_draw_now(need, false, false, Duration::from_millis(200)),
            "with nothing to draw, the spinner frame waits for its budget"
        );
        assert!(
            should_draw_now(need, false, false, Duration::from_millis(250)),
            "the indicator moves four times a second"
        );
    }

    /// The pointer keeps its own pace while a tool runs: a hover highlight
    /// that trails the hand by a quarter of a second reads as lag.
    #[test]
    fn hover_keeps_its_pace_at_the_waiting_rate() {
        let need = FrameNeed::Waiting;
        assert!(should_draw_now(need, false, true, Duration::from_millis(40)));
        assert!(!should_draw_now(need, false, true, Duration::from_millis(30)));
    }

    /// Nothing changed and nothing is animating: no frame.
    ///
    /// The loop drew one a second whatever happened, to keep the top bar's
    /// clock current — but that clock changes once a minute, so fifty-nine
    /// frames a minute redrew a screen identical to the one before. It also
    /// drew ten a second while a response object existed, whether or not
    /// anything was arriving on it.
    #[test]
    fn nothing_changed_and_no_animation_means_no_frame() {
        let need = FrameNeed::Idle;
        assert!(
            !should_draw_now(need, false, false, Duration::from_secs(1)),
            "a second with nothing changed must not buy a frame"
        );
        assert!(
            !should_draw_now(need, false, false, Duration::from_millis(120)),
            "a quiet response is not a stream and must not be paced like one"
        );
        assert!(
            should_draw_now(need, true, false, Duration::from_millis(16)),
            "what the person typed still draws at the input cap"
        );
        assert!(
            should_draw_now(need, false, true, Duration::from_millis(40)),
            "so does the pointer, on its own budget"
        );
    }

    /// A response object that outlived its stream is not a stream.
    ///
    /// This is the state that cost 1.5 % of a core in lote 39 (three times the
    /// resting 0.5 %, three repetitions): the placeholder is there, nothing is
    /// arriving, and the loop paced ten frames a second because the object
    /// existed. A turn parked on an approval and a stream that ended without
    /// its placeholder being cleared both reach it. Only text that lands earns
    /// that pace.
    #[test]
    fn a_response_that_is_not_receiving_is_not_a_stream() {
        let mut app = running_app();
        app.active_session_mut().unwrap().is_agent_running = false;
        app.active_session_mut().unwrap().streaming_response =
            Some(crate::tui::models::StreamingResponse::new());
        assert!(!app.text_arriving(), "nothing has landed on it");
        assert_eq!(app.animation_need(), FrameNeed::Idle, "nor is it animating");
        app.note_stream_text();
        assert!(app.text_arriving(), "a chunk landing does earn the pace");
    }

    /// A countdown on screen keeps the waiting budget.
    ///
    /// "waiting for the provider: 12 s" and the two-key exit prompt both spell
    /// out a number that has to keep up with the clock, and the prompt has to
    /// disappear when it expires. Nothing else redraws for them now that the
    /// idle budget no longer draws a frame a second to see whether anything
    /// changed.
    #[test]
    fn a_countdown_on_screen_keeps_the_waiting_budget() {
        let mut app = App::default();
        app.startup_complete = true;
        app.exit_prompt_until = Some(Instant::now() + Duration::from_secs(2));
        assert_eq!(app.animation_need(), FrameNeed::Waiting);
        assert!(app.countdown_is_live(), "the loop watches this to erase it");
        app.exit_prompt_until = Some(Instant::now() - Duration::from_secs(1));
        assert_eq!(app.animation_need(), FrameNeed::Idle, "expired: nothing moves");
        assert!(!app.countdown_is_live());
    }

    /// With text arriving the budget is the old 40 ms one, unchanged.
    #[test]
    fn the_fast_rate_keeps_the_25_fps_budget() {
        let need = FrameNeed::Animation;
        assert!(!should_draw_now(need, true, false, Duration::from_millis(30)));
        assert!(should_draw_now(need, true, false, Duration::from_millis(40)));
    }
}

#[cfg(test)]
mod anim_clock_tests {
    use super::*;

    #[test]
    fn the_frame_number_comes_from_the_clock_and_not_from_being_asked() {
        // The whole defect in one assertion: calling this a thousand times in
        // a row must not advance it, because a run loop spinning on mouse
        // events is exactly that — a thousand calls in no time at all.
        let app = App::default();

        let first = app.anim_frame();
        for _ in 0..1000 {
            let _ = app.anim_frame();
        }

        assert_eq!(
            app.anim_frame(),
            first,
            "anim_frame advanced by being read; it must only advance with time"
        );
    }

    #[test]
    fn it_advances_once_real_time_passes() {
        let mut app = App::default();

        // Move the epoch back instead of sleeping: same arithmetic, no test
        // that takes a tenth of a second to prove a division.
        app.anim_epoch = Instant::now() - Duration::from_millis(ANIM_FRAME_MS * 7);

        assert_eq!(app.anim_frame(), 7);
    }

    #[test]
    fn the_splash_gate_is_reached_by_waiting_not_by_working() {
        // SPLASH_DONE_FRAME used to be compared against a run-loop counter, so
        // a busy splash reached it early. Pin the duration it now means.
        let mut app = App::default();

        app.anim_epoch = Instant::now() - Duration::from_millis(ANIM_FRAME_MS * SPLASH_DONE_FRAME);
        assert!(app.anim_frame() >= SPLASH_DONE_FRAME);

        app.anim_epoch = Instant::now() - Duration::from_millis(100);
        assert!(
            app.anim_frame() < SPLASH_DONE_FRAME,
            "a tenth of a second must not finish the splash"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::ScrollArea;
    use ratatui::layout::Rect;

    #[test]
    fn ease_out_cubic_endpoints_and_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        // Clamped outside the unit range.
        assert_eq!(ease_out_cubic(-0.5), 0.0);
        assert_eq!(ease_out_cubic(1.5), 1.0);
        // Monotonic non-decreasing across the range.
        let mut prev = 0.0;
        for i in 1..=20 {
            let v = ease_out_cubic(i as f32 / 20.0);
            assert!(v >= prev, "not monotonic at {i}");
            prev = v;
        }
        // Ease-OUT: most of the distance is covered early.
        assert!(ease_out_cubic(0.5) > 0.5);
    }

    #[test]
    fn pulse_oscillates_in_unit_range_with_period() {
        for i in 0..100 {
            let t = i as f32 * 0.013;
            let v = pulse(t, 1.2);
            assert!((0.0..=1.0).contains(&v), "out of range at {t}: {v}");
        }
        // Same phase one period apart.
        let a = pulse(0.3, 1.2);
        let b = pulse(0.3 + 1.2, 1.2);
        assert!((a - b).abs() < 1e-5);
        // Degenerate period never divides by zero.
        assert_eq!(pulse(1.0, 0.0), 0.0);
    }

    #[test]
    fn sweep_highlight_triangular_window() {
        // Center char gets full brightness.
        assert_eq!(sweep_highlight(5, 5.0, 3), 1.0);
        // Linear falloff inside the window.
        let h = sweep_highlight(6, 5.0, 3);
        assert!((h - 2.0 / 3.0).abs() < 1e-6);
        // Outside the window: no highlight. Symmetric.
        assert_eq!(sweep_highlight(8, 5.0, 3), 0.0);
        assert_eq!(sweep_highlight(2, 5.0, 3), 0.0);
        // Window can sit off the left edge (fractional pos, negative).
        assert_eq!(sweep_highlight(0, -3.0, 3), 0.0);
        assert!(sweep_highlight(0, -1.0, 3) > 0.0);
        assert!(sweep_highlight(0, 0.5, 3) > 0.0);
    }

    #[test]
    fn looping_sweep_enters_left_and_exits_right() {
        let len = 6;
        let w = 3;
        let start = looping_sweep_pos(len, w, 0, 1400);
        let end = looping_sweep_pos(len, w, 1399, 1400);
        assert!(start < 0.0, "starts off-screen left: {start}");
        assert!(end > len as f32, "ends off-screen right: {end}");
        // Mid-period the window is over the text.
        let mid = looping_sweep_pos(len, w, 700, 1400);
        assert!(mid > 0.0 && mid < len as f32);
    }

    #[test]
    fn single_sweep_returns_none_when_over() {
        assert!(single_sweep_pos(10, 3, Duration::ZERO, BADGE_SWEEP_DUR).is_some());
        assert!(single_sweep_pos(10, 3, BADGE_SWEEP_DUR, BADGE_SWEEP_DUR).is_none());
        assert!(single_sweep_pos(10, 3, Duration::ZERO, Duration::ZERO).is_none());
    }

    fn scrolled_app() -> App {
        let mut app = App::default();
        app.scroll_area = Some(ScrollArea {
            area: Rect::new(0, 0, 80, 24),
            total_lines: 500,
            visible_height: 24,
            max_scroll: 476,
        });
        if let Some(s) = app.active_session_mut() {
            s.scroll_offset = usize::MAX; // pinned at bottom
        }
        app
    }

    #[test]
    fn smooth_scroll_starts_from_bottom_and_animates_up() {
        let mut app = scrolled_app();
        let now = Instant::now();
        app.smooth_scroll_lines_at(-12, now);
        let anim = app.scroll_anim.as_ref().expect("animation scheduled");
        assert_eq!(anim.from, 476.0);
        assert_eq!(anim.to, 464.0);
        // Mid-flight the eased offset is between from and to.
        app.tick_smooth_scroll_at(now + Duration::from_millis(90));
        let mid = app.active_session().unwrap().scroll_offset;
        assert!(mid < 476 && mid >= 464, "mid = {mid}");
        assert!(app.wants_animation_frame() || app.scroll_anim.is_some());
        // Done: lands exactly on the target and the animation clears.
        app.tick_smooth_scroll_at(now + SCROLL_ANIM_DUR + Duration::from_millis(1));
        assert!(app.scroll_anim.is_none());
        assert_eq!(app.active_session().unwrap().scroll_offset, 464);
    }

    #[test]
    fn smooth_scroll_retargets_mid_flight_and_clamps() {
        let mut app = scrolled_app();
        let now = Instant::now();
        app.smooth_scroll_lines_at(-12, now);
        // Second wheel tick early in the flight (progress < 0.5): the
        // animation re-anchors from the eased position, target
        // accumulates onto the previous target so a fast wheel doesn't
        // restart the easing every tick. The coalesce branch (progress
        // > 0.5) is covered by `smooth_scroll_coalesces_late_retarget`
        // below.
        app.smooth_scroll_lines_at(-12, now + Duration::from_millis(50));
        let anim = app.scroll_anim.as_ref().unwrap();
        assert_eq!(anim.to, 452.0, "deltas accumulate onto the target");
        assert!(anim.from > 452.0 && anim.from < 476.0);
        // Scrolling past the top clamps to 0.
        app.smooth_scroll_lines_at(-10_000, now + Duration::from_millis(80));
        assert_eq!(app.scroll_anim.as_ref().unwrap().to, 0.0);
        // Landing at the bottom re-pins to usize::MAX.
        app.smooth_scroll_lines_at(10_000, now + Duration::from_millis(110));
        assert_eq!(app.scroll_anim.as_ref().unwrap().to, 476.0);
        app.tick_smooth_scroll_at(now + Duration::from_secs(1));
        assert_eq!(app.active_session().unwrap().scroll_offset, usize::MAX);
    }

    // P4b — when the in-flight animation is past 50% done, retargeting
    // keeps `from` and `started` and only moves `to` (and the duration
    // for the new delta). This avoids the easing curve snapping back to
    // its slow-start region on every burst tick, which is what made the
    // scroll read as "stutter".
    #[test]
    fn smooth_scroll_coalesces_late_retarget() {
        let mut app = scrolled_app();
        let now = Instant::now();
        // 12 lines → medium delta → 150ms duration. At 100ms the
        // animation is past 50% done.
        app.smooth_scroll_lines_at(-12, now);
        let original = app.scroll_anim.as_ref().unwrap().clone();
        // Make sure we're really in the coalesce regime.
        assert!(
            original.progress(now + Duration::from_millis(100)) > 0.5,
            "preconditions: animation should be past 50% at 100ms"
        );
        app.smooth_scroll_lines_at(-12, now + Duration::from_millis(100));
        let anim = app.scroll_anim.as_ref().unwrap();
        assert_eq!(
            anim.from, original.from,
            "coalesce keeps `from` so the easing curve doesn't restart"
        );
        assert_eq!(anim.started, original.started, "started is preserved");
        assert_eq!(
            anim.to,
            original.to - 12.0,
            "the new delta still moves `to`"
        );
    }

    // P4a — duration is a function of the delta magnitude.
    #[test]
    fn smooth_scroll_duration_scales_with_delta() {
        let s = |d: f64| scroll_anim_duration(d);
        assert_eq!(s(0.0), Duration::from_millis(90));
        assert_eq!(s(-4.0), Duration::from_millis(90));
        assert_eq!(s(-5.0), Duration::from_millis(150));
        assert_eq!(s(-15.0), Duration::from_millis(150));
        assert_eq!(s(-16.0), Duration::from_millis(220));
        assert_eq!(s(-500.0), Duration::from_millis(220));
    }

    #[test]
    fn smooth_scroll_dies_on_session_switch() {
        let mut app = scrolled_app();
        let now = Instant::now();
        app.smooth_scroll_lines_at(-12, now);
        // Simulate a session switch: animation belongs to the old session id.
        app.active_session_id = Some("other".into());
        app.tick_smooth_scroll_at(now + Duration::from_millis(50));
        assert!(app.scroll_anim.is_none(), "animation dropped on switch");
    }
}
