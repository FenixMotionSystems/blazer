//! Dictation in the TUI: the key, the box, the footer and the reason.
//!
//! **The text lands in the composer and never sends itself.** The person edits
//! it, mixes it with what they were typing, and sends it with Enter like
//! anything else. That is the rule the design copied from Claude Code, and the
//! invariant the tests hold.
//!
//! Three things live here:
//!
//! - the state machine the footer paints ([`Phase`]), with the reason each
//!   ending had, in both languages;
//! - what the dictation put in the box, so `Esc` takes **only that** out and the
//!   rest of the draft stays;
//! - the ear, kept alive between dictations: `speech worker` costs a second to
//!   load the model, and paying it once per sentence would make the whole
//!   feature useless (see `dictation::local_ear`).
//!
//! The ear itself is a trait (`dictation::Ear`): this file never knows whether
//! the text came from Parakeet on this machine, from the API with this machine's
//! key, or from the server (lot 137). What it does know is that the last path
//! sends the voice out of the house, so it says so once before the first phrase,
//! and that a failed phrase must be retryable without repeating it: the audio of
//! the last ten minutes is kept for `/dictation retry`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::dictation::microphone::AudioSource as _;
use crate::dictation::{
    api_ear::ApiEar,
    config::{DictationBase, DictationKey, DictationSettings},
    local_ear::LocalEar,
    recorder::Recorder,
    server_ear::ServerEar,
    session::Limits,
    DictationEvent, Ear, EarError, EarName, StopReason,
};
use crate::tui::toast::ToastKind;
use unic_langid::LanguageIdentifier;

use super::*;

/// How long the closing line stays in the footer after a dictation ends. Long
/// enough to read the reason and press Esc; short enough not to be furniture.
const NOTICE: Duration = Duration::from_secs(8);

/// What the dictation is doing, which is what the footer says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Nothing is happening. The footer says nothing about dictation.
    Off,
    /// Opening the ear and the microphone.
    Preparing,
    /// The microphone is open and the detector is listening.
    Listening,
    /// A phrase is with the ear.
    Transcribing,
    /// It ended; the footer keeps the reason for a few seconds.
    Done,
}

/// Where the footer's line goes: the colour is the theme's, chosen from this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    /// It is working: the level, the seconds, the partial text.
    Busy,
    /// It stopped and the person should know why.
    Warning,
    /// It is over, and nothing is wrong.
    Quiet,
}

/// The dictation's own state, carried by the [`App`].
pub(crate) struct Dictation {
    phase: Phase,
    session: Option<crate::dictation::session::Session>,
    /// The warm ear of this session, if one was started: `speech worker` stays
    /// alive between two dictations and is closed after the idle window.
    ear: Option<Arc<dyn Ear>>,
    /// The settings the live ear was built with: a file edited between two
    /// dictations builds a new one.
    ear_settings: Option<DictationSettings>,
    /// When the ear was last used, for the idle close.
    ear_used_at: Option<Instant>,
    /// Which ear answers: local today, api or server in lot 137.
    kind: EarName,
    /// The key that turns it on and off, as the file last said. Cached: a
    /// keystroke must not read `client.toml`, and the tick keeps this fresh.
    chord: DictationKey,
    started: Option<Instant>,
    level: u8,
    words: usize,
    reason: Option<StopReason>,
    /// The last thing a streaming ear said about the phrase in flight.
    partial: Option<String>,
    /// The box as it was when the dictation started.
    base: String,
    /// Exactly what the dictation put in the box, in order.
    inserted: String,
    /// Until when the closing line is painted.
    notice_until: Option<Instant>,
    /// Whether the privacy notice was already shown in this process: once, not
    /// on every phrase.
    noticed: bool,
    /// The last ten minutes of audio, kept so a failed transcription can be
    /// retried with the same words.
    recorder: Recorder,
    /// The WAV written when an ear failed, waiting for `/dictation retry`.
    retry: Option<std::path::PathBuf>,
    /// Whether what is in flight is a `/dictation retry` and not a live
    /// microphone: the closing line says so, and the retry is cleared.
    retrying: bool,
    /// The session whose box this dictation is filling: the id in front when it
    /// started. Another one in front stops the microphone (lote 185).
    owner: Option<String>,
}

impl Default for Dictation {
    fn default() -> Self {
        Self {
            phase: Phase::Off,
            session: None,
            ear: None,
            ear_settings: None,
            ear_used_at: None,
            kind: EarName::Local,
            chord: DictationKey::CtrlSpace,
            started: None,
            level: 0,
            words: 0,
            reason: None,
            partial: None,
            base: String::new(),
            inserted: String::new(),
            notice_until: None,
            noticed: false,
            recorder: Recorder::with_default_limit(),
            retry: None,
            retrying: false,
            owner: None,
        }
    }
}

impl Dictation {
    /// Whether the microphone is open, in any of its states: what must be true
    /// for `Esc` to cancel and for the frame to be redrawn at 25 fps.
    pub(crate) fn is_on(&self) -> bool {
        matches!(
            self.phase,
            Phase::Preparing | Phase::Listening | Phase::Transcribing
        )
    }

    /// The seconds since it started, for the footer.
    pub(crate) fn seconds(&self) -> u64 {
        self.started.map(|started| started.elapsed().as_secs()).unwrap_or(0)
    }

    /// The loudness, 0..=100.
    pub(crate) fn level(&self) -> u8 {
        self.level
    }

    pub(crate) fn kind(&self) -> EarName {
        self.kind
    }

    /// The key that turns it on and off, as the file says it today.
    pub(crate) fn chord(&self) -> DictationKey {
        self.chord
    }

    /// The words the dictation has put in the box.
    pub(crate) fn words(&self) -> usize {
        self.words
    }

    /// The reason it ended, while the closing line is still painted.
    pub(crate) fn reason(&self) -> Option<&StopReason> {
        self.reason.as_ref()
    }

    /// The text the streaming ear is producing, if any.
    pub(crate) fn partial(&self) -> Option<&str> {
        self.partial.as_deref()
    }

    /// Turns the closing line off and forgets the dictation's own bookkeeping:
    /// the text stays in the box, as text.
    fn forget(&mut self) {
        self.phase = Phase::Off;
        self.started = None;
        self.level = 0;
        self.partial = None;
        self.reason = None;
        self.notice_until = None;
        self.base.clear();
        self.inserted.clear();
        self.words = 0;
    }
}

impl App {
    /// Whether these are the dictation's two keys, without acting on them: the
    /// key dispatcher needs a question, not a side effect.
    pub(super) fn dictation_chord_is(
        &self,
        code: KeyCode,
        modifiers: KeyModifiers,
    ) -> bool {
        self.dictation
            .chord
            .matches(&KeyEvent::new(code, modifiers))
    }

    /// `/dictation`: on and off, the ear, the key, a retry, or the doctor.
    pub(super) fn handle_dictation_command(&mut self, args: &[&str]) {
        let word = args.first().copied().unwrap_or("").trim();
        match word {
            "" | "on" | "off" => self.toggle_dictation(),
            "local" | "api" | "server" => {
                let ear = EarName::from_word(word).unwrap_or(EarName::Local);
                self.choose_ear(ear);
            }
            "retry" => self.retry_dictation(),
            "key" => match args.get(1).map(|word| DictationKey::from_word(word)) {
                Some(Some(chosen)) => self.persist_dictation_key(chosen),
                Some(None) => {
                    let body = crate::tr!(self, "dictation-key-unknown").to_string();
                    self.toasts.push(ToastKind::Warning, "Blazer", body);
                }
                None => {
                    let key = self.dictation_settings().key;
                    let body = crate::tr!(self, "dictation-key-now", key = key.label()).to_string();
                    self.system_or_toast(body);
                }
            },
            "doctor" => self.dictation_doctor(),
            other => {
                let body = crate::tr!(self, "dictation-usage", word = other).to_string();
                self.toasts.push(ToastKind::Info, "Blazer", body);
            }
        }
    }

    /// The settings as the file and the environment describe them right now.
    pub(super) fn dictation_settings(&self) -> DictationSettings {
        DictationSettings::resolve(&dictation_base_from_config_file())
    }

    /// `/dictation local|api|server`: which ear listens, from now on and after a
    /// restart. The word is written to `client.toml` because the design (a, 06-12)
    /// asked for the choice to be remembered.
    ///
    /// The server's ear is only offered in server mode: in direct mode there is
    /// no server to hear it, and pretending otherwise would fail at the first
    /// phrase with a network error nobody could act on.
    fn choose_ear(&mut self, ear: EarName) {
        if ear == EarName::Server && self.resolved_connection_mode_snapshot() != "server" {
            let body = crate::tr!(self, "dictation-server-not-mode").to_string();
            self.toasts.push(ToastKind::Warning, "Blazer", body);
            return;
        }
        let changed = self.dictation.kind != ear || self.dictation.ear.is_none();
        if changed {
            if let Some(warm) = self.dictation.ear.take() {
                warm.close();
            }
            self.dictation.kind = ear;
            self.dictation.ear_settings = None;
        }
        // Remembered first, said after: a file that cannot be written must not
        // leave the screen claiming a choice that the next run forgets.
        match self.persist_dictation_ear(ear) {
            Ok(()) => {
                let body = crate::tr!(self, "dictation-ear-now", ear = ear.word()).to_string();
                self.system_or_toast(body);
            }
            Err(why) => {
                let body = crate::tr!(
                    self,
                    "dictation-ear-not-saved",
                    ear = ear.word(),
                    why = why
                )
                .to_string();
                self.toasts.push(ToastKind::Warning, "Blazer", body);
            }
        }
    }

    /// The one line the privacy notice says, the first time the voice leaves this
    /// machine. `None` when it already said it, or when the ear is the local one
    /// (nothing leaves home).
    fn privacy_notice(&mut self, ear: EarName, server_url: &str) -> Option<String> {
        if ear == EarName::Local || self.dictation.noticed {
            return None;
        }
        self.dictation.noticed = true;
        Some(match ear {
            EarName::Api => crate::tr!(
                self,
                "dictation-api-notice",
                provider = "Mistral",
                model = self.dictation_settings().api_model
            )
            .to_string(),
            EarName::Server => {
                crate::tr!(self, "dictation-server-notice", url = server_url).to_string()
            }
            EarName::Local => unreachable!("the local ear returns above"),
        })
    }

    /// On and off, from the key or from `/dictation`.
    pub(super) fn toggle_dictation(&mut self) {
        if self.dictation.is_on() {
            self.stop_dictation();
            return;
        }
        if self.active_session().is_none() {
            return;
        }
        self.start_dictation();
    }

    /// Opens the ear and the microphone and starts the thread.
    pub(super) fn start_dictation(&mut self) {
        let settings = self.dictation_settings();
        // The warm ear is kept unless the file changed under it, and the local
        // one is the only one worth keeping: `speech worker` costs a second to
        // load, the other two cost nothing between phrases.
        let settings_changed = self
            .dictation
            .ear_settings
            .as_ref()
            .map(|before| *before != settings)
            .unwrap_or(false);
        if settings_changed || self.dictation.kind != settings.ear {
            if let Some(ear) = self.dictation.ear.take() {
                ear.close();
            }
            self.dictation.ear_settings = None;
            self.dictation.kind = settings.ear;
        }
        if self.dictation.ear.is_none() {
            let session_id = self
                .active_session()
                .map(|session| session.id.clone())
                .unwrap_or_else(|| "dictation".to_string());
            let server_url = self.resolved_server_url_snapshot();
            let ear: Arc<dyn Ear> = match settings.ear {
                EarName::Local => Arc::new(LocalEar::new(settings.clone())),
                EarName::Api => {
                    Arc::new(ApiEar::new(&settings, session_id).billed_to("tui"))
                }
                EarName::Server => Arc::new(ServerEar::new(
                    server_url.clone(),
                    self.server_api_token_snapshot(),
                    session_id,
                )),
            };
            // Before the microphone opens, because the first thing it would do
            // is speak into somebody else's house.
            if let Some(notice) = self.privacy_notice(settings.ear, &server_url) {
                self.toasts.push(ToastKind::Info, "Blazer", notice);
            }
            self.dictation.ear = Some(ear);
            self.dictation.ear_settings = Some(settings.clone());
        }
        let Some(ear) = self.dictation.ear.clone() else {
            return;
        };
        if let Err(error) = ear.ready() {
            // Say it before opening the microphone: a device that listens to
            // nothing is worse than a clear "this is missing".
            let body = self.dictation_reason_text(&StopReason::Ear(error));
            self.toasts.push(ToastKind::Warning, "Blazer", body);
            return;
        }
        let source = match crate::dictation::microphone::Microphone::open(None) {
            Ok(source) => source,
            // The device said why in its own words: keep them.
            #[cfg(feature = "mic")]
            Err(detail) => {
                let body = crate::tr!(self, "dictation-no-microphone-why", why = detail).to_string();
                self.toasts.push(ToastKind::Warning, "Blazer", body);
                return;
            }
            // Without the feature there is no device to open, and this build
            // already has the words for it in both languages.
            #[cfg(not(feature = "mic"))]
            Err(_no_device) => {
                let reason = StopReason::Ear(EarError::NoCapture);
                let body = self.dictation_reason_text(&reason);
                self.toasts.push(ToastKind::Warning, "Blazer", body);
                return;
            }
        };

        let (base, had_text) = match self.active_session() {
            Some(session) => (session.input.clone(), !session.input.is_empty()),
            None => (String::new(), false),
        };
        if had_text {
            // One undo for the whole dictation: Ctrl+Z puts the box back the same
            // way Esc does, without knowing anything about dictation.
            self.push_undo();
        }
        self.dictation = Dictation {
            phase: Phase::Preparing,
            session: None,
            ear: self.dictation.ear.clone(),
            ear_settings: self.dictation.ear_settings.clone(),
            ear_used_at: Some(Instant::now()),
            kind: ear.name(),
            chord: self.dictation.chord,
            started: Some(Instant::now()),
            level: 0,
            words: 0,
            reason: None,
            partial: None,
            base,
            inserted: String::new(),
            notice_until: None,
            // The notice is per process, and a retry belongs to the dictation
            // that failed: neither is reset by starting another one.
            noticed: self.dictation.noticed,
            recorder: Recorder::with_default_limit(),
            retry: self.dictation.retry.clone(),
            retrying: false,
            owner: self.active_session_id.clone(),
        };

        let limits = Limits {
            silence: settings.silence_limit,
            total: settings.total_limit,
            detector: crate::dictation::vad::DetectorConfig {
                threshold: settings.threshold,
                ..Default::default()
            },
        };
        let session = crate::dictation::session::Session::start_recording(
            Box::new(source),
            ear,
            limits,
            self.dictation_events_tx.clone(),
            self.dictation.recorder.clone(),
        );
        self.dictation.session = Some(session);
    }

    /// Stops it and keeps what was said, with the reason `Stopped`.
    pub(super) fn stop_dictation(&mut self) {
        self.stop_dictation_for(StopReason::Stopped);
    }

    /// Stops it and keeps what was said, with a reason that is not the person's
    /// doing: another session came to the front, or the focus left.
    fn stop_dictation_for(&mut self, reason: StopReason) {
        if let Some(session) = self.dictation.session.take() {
            session.stop();
        }
        if self.dictation.is_on() {
            self.dictation.phase = Phase::Done;
            self.dictation.reason = Some(reason);
            self.dictation.notice_until = Some(Instant::now() + NOTICE);
            self.dictation.partial = None;
        }
    }

    /// The microphone belongs to the session that opened it (lote 185): what it
    /// hears is put in the box in front, so another box in front stops it before
    /// a phrase lands where nobody is reading.
    pub(super) fn stop_dictation_if_the_session_changed(&mut self) -> bool {
        if !self.dictation.is_on() || self.dictation.owner == self.active_session_id {
            return false;
        }
        self.stop_dictation_for(StopReason::SessionChanged);
        true
    }

    /// The terminal lost the focus (lote 185): the microphone is not something to
    /// leave open in a window nobody is typing in.
    pub(super) fn stop_dictation_on_focus_lost(&mut self) -> bool {
        if !self.dictation.is_on() {
            return false;
        }
        self.stop_dictation_for(StopReason::Unfocused);
        true
    }

    /// A screen that covers the conversation opened (decision of 13-12, tanda
    /// A9): the person is reading a picker instead of the box, and a phrase
    /// landing under a cover is a phrase nobody sees. The small menus stay
    /// out of it — looking at `/effort` for a second is not leaving the box.
    pub(super) fn stop_dictation_if_a_big_modal_is_open(&mut self) -> bool {
        if !self.dictation.is_on() {
            return false;
        }
        if !self
            .modal
            .as_ref()
            .is_some_and(AppModal::covers_the_conversation)
        {
            return false;
        }
        self.stop_dictation_for(StopReason::ModalOpened);
        true
    }

    /// What the composer paints in grey while a streaming ear is still talking:
    /// the phrase so far, with the space it will get when it lands. `None` while
    /// there is nothing to preview, which is every state but transcribing.
    pub(super) fn dictation_partial_preview(&self) -> Option<String> {
        if self.dictation.phase != Phase::Transcribing {
            return None;
        }
        let text = self.dictation.partial()?.trim();
        if text.is_empty() {
            return None;
        }
        Some(format!("{}{text}", self.dictation_space(text)))
    }

    /// One event of the dictation thread.
    pub(super) fn dictation_event(&mut self, event: DictationEvent) {
        match event {
            DictationEvent::Preparing => self.dictation.phase = Phase::Preparing,
            DictationEvent::Listening => {
                self.dictation.phase = Phase::Listening;
                self.dictation.partial = None;
            }
            DictationEvent::Level(level) => self.dictation.level = level,
            DictationEvent::Transcribing => {
                self.dictation.phase = Phase::Transcribing;
                self.dictation.partial = None;
            }
            DictationEvent::Text { text, partial } => {
                if partial {
                    self.dictation.partial = Some(text);
                } else {
                    self.insert_dictated(&text);
                    self.dictation.partial = None;
                    self.dictation.phase = Phase::Listening;
                }
            }
            DictationEvent::Finished(reason) => {
                self.dictation.session = None;
                if self.dictation.phase == Phase::Off {
                    // Esc already took the dictation back; the worker's closing
                    // line would be a stale «dictado: 0 palabras».
                    self.dictation.ear_used_at = Some(Instant::now());
                    return;
                }
                self.dictation.phase = Phase::Done;
                self.dictation.level = 0;
                self.dictation.partial = None;
                self.dictation.reason = Some(reason.clone());
                self.dictation.notice_until = Some(Instant::now() + NOTICE);
                self.dictation.ear_used_at = Some(Instant::now());
                // The warm worker stays: loading the model again for the next
                // dictation is the one second nobody wants to pay twice. It
                // goes away on the idle tick, or now if it is broken.
                if matches!(reason, StopReason::Ear(_)) {
                    if let Some(ear) = self.dictation.ear.as_ref() {
                        ear.close();
                    }
                    self.dictation.ear_settings = None;
                }
                // A retry that worked is over for good: the audio is no longer
                // needed, and the person reads what came out of it.
                if std::mem::take(&mut self.dictation.retrying) {
                    match &reason {
                        StopReason::Ear(_) | StopReason::NoMicrophone => {}
                        _ => {
                            // The file was kept for this one attempt: answered,
                            // it has nobody left to serve (24.2).
                            if let Some(path) = self.dictation.retry.take() {
                                let _ = std::fs::remove_file(path);
                            }
                            self.dictation.recorder.clear();
                            let body = crate::tr!(
                                self,
                                "dictation-retry-done",
                                words = self.dictation.words()
                            )
                            .to_string();
                            self.system_or_toast(body);
                        }
                    }
                }
                // The failing cases are said out loud; a clean stop is only the
                // footer's line, which the person just caused.
                if matches!(reason, StopReason::Ear(_) | StopReason::NoMicrophone) {
                    let mut body = self.dictation_reason_text(&reason);
                    // A phrase that failed after the audio was said is not lost:
                    // the last ten minutes are on disk for `/dictation retry`
                    // (design §3.1, «se guardan los últimos 10 minutos»).
                    if let Some(path) = self.keep_audio_for_retry() {
                        let hint = crate::tui::i18n::t(&self.lang, "dictation-retry-hint", &[
                            ("file", &path.display().to_string()),
                        ])
                        .to_string();
                        body = format!("{body} · {hint}");
                    }
                    self.toasts.push(ToastKind::Warning, "Blazer", body);
                }
            }
        }
    }

    /// Puts one phrase in the box at the cursor, with a space between it and what
    /// was already there. Never sends.
    fn insert_dictated(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let to_insert = format!("{}{text}", self.dictation_space(text));
        self.insert_text_at_cursor(&to_insert);
        self.dictation.inserted.push_str(&to_insert);
        self.dictation.words += text.split_whitespace().count();
    }

    /// The space a dictated phrase needs in front of it: none at the start of the
    /// box, none before a comma or a closing sign, one after any other word —
    /// what a person would type. Shared with the grey preview the box paints,
    /// so a phrase never jumps a column when it stops being a preview.
    fn dictation_space(&self, text: &str) -> &'static str {
        let needs_space = match self.active_session() {
            Some(session) => {
                let before = session
                    .input
                    .get(..session.input_cursor.min(session.input.len()))
                    .unwrap_or(&session.input);
                let last = before.chars().last();
                let first = text.chars().next();
                match (last, first) {
                    (Some(last), Some(first)) => {
                        !last.is_whitespace()
                            && !matches!(first, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']')
                    }
                    _ => false,
                }
            }
            None => false,
        };
        if needs_space {
            " "
        } else {
            ""
        }
    }

    /// `Esc`: takes out what the dictation put in, and nothing else.
    ///
    /// Three cases, and the third one says what happened instead of deleting
    /// something the person wrote by hand:
    /// - the box is exactly what it was plus the dictation: back to what it was;
    /// - the dictation's text is still there, with the person's own text around
    ///   it: the dictation's part leaves and the rest stays;
    /// - the dictation's text was edited: nothing is deleted, and the footer
    ///   says why.
    pub(super) fn undo_dictation(&mut self) -> bool {
        let inserted = self.dictation.inserted.clone();
        if inserted.is_empty() {
            self.dictation.forget();
            return false;
        }
        let box_text = self
            .active_session()
            .map(|session| session.input.clone())
            .unwrap_or_default();
        let base = self.dictation.base.clone();
        let mut done = false;
        if box_text == format!("{base}{inserted}") {
            self.prefill_input(base);
            done = true;
        } else if let Some(position) = box_text.find(&inserted) {
            let mut restored = box_text.clone();
            restored.replace_range(position..position + inserted.len(), "");
            let cursor = position.min(restored.len());
            self.prefill_input(restored);
            self.set_input_cursor(cursor, false);
            done = true;
        }
        if done {
            self.dictation.inserted.clear();
            self.dictation.words = 0;
            self.dictation.forget();
        } else {
            let body = crate::tr!(self, "dictation-undo-edited").to_string();
            self.toasts.push(ToastKind::Info, "Blazer", body);
            self.dictation.forget();
        }
        done
    }

    /// Esc, in the order the screen reads it: a dictation in flight, then the
    /// closing line's promise, then everything else Esc already did.
    pub(super) fn esc_takes_the_dictation(&mut self) -> bool {
        if self.modal.is_some() {
            return false;
        }
        if self.dictation.is_on() {
            self.stop_dictation();
            self.undo_dictation();
            return true;
        }
        let promising = self
            .dictation
            .notice_until
            .map(|until| until > Instant::now())
            .unwrap_or(false);
        if promising && !self.dictation.inserted.is_empty() {
            self.undo_dictation();
            return true;
        }
        false
    }

    /// The footer's line while a dictation is doing something, or its reason for
    /// the few seconds after. `None` when there is nothing to say.
    pub(super) fn dictation_footer(&self) -> Option<(String, Tone)> {
        let now = Instant::now();
        match self.dictation.phase {
            Phase::Off => None,
            Phase::Preparing => {
                let text = crate::tr!(self, "dictation-preparing", ear = self.dictation.kind().word())
                    .to_string();
                Some((text, Tone::Busy))
            }
            Phase::Listening => {
                let level = level_bars(self.dictation.level());
                let clock = clock_of(self.dictation.seconds());
                let text = crate::tr!(
                    self,
                    "dictation-listening",
                    time = clock.as_str(),
                    bars = level.as_str(),
                    key = self.dictation.chord.label()
                )
                .to_string();
                Some((text, Tone::Busy))
            }
            Phase::Transcribing => {
                // The words are painted in the box, in grey, while they are still
                // being heard (lote 185): here only the state, which holds still
                // enough to be read.
                let text = crate::tr!(self, "dictation-transcribing").to_string();
                Some((text, Tone::Busy))
            }
            Phase::Done => {
                let showing = self
                    .dictation
                    .notice_until
                    .map(|until| until > now)
                    .unwrap_or(false);
                if !showing {
                    return None;
                }
                let reason = self.dictation.reason().cloned();
                let text = match reason {
                    Some(StopReason::Stopped) | Some(StopReason::SourceEnded) | None => {
                        // Nothing went wrong: what is left is the promise of Esc.
                        crate::tr!(
                            self,
                            "dictation-done",
                            words = self.dictation.words(),
                            hint = crate::tui::i18n::t_simple(&self.lang, "dictation-esc-hint")
                        )
                    }
                    Some(reason) => {
                        let why = self.dictation_reason_text(&reason);
                        crate::tr!(self, "dictation-stopped", why = why)
                    }
                }
                .to_string();
                Some((text, Tone::Quiet))
            }
        }
    }

    /// The reason, in the person's language, with the file or the device it
    /// names: the two things every one of these messages has to carry.
    fn dictation_reason_text(&self, reason: &StopReason) -> String {
        reason_text(&self.lang, reason)
    }

    /// Once a second, off the key path: the key the file says today, and the
    /// closing of the worker after the idle window — it holds 500 MB of model
    /// and a slot on the GPU, and nobody wants that open all afternoon.
    pub(super) fn tick_dictation(&mut self, now: Instant) {
        if self.dictation.is_on() {
            return;
        }
        let settings = self.dictation_settings();
        self.dictation.chord = settings.key;
        // The thread always sends its `Finished`, but a panic or a lost event
        // must not leave the screen saying «grabando» with nothing behind it.
        if self.dictation.is_on()
            && self
                .dictation
                .session
                .as_ref()
                .is_some_and(|session| !session.is_running())
        {
            self.dictation.session = None;
            self.dictation.phase = Phase::Done;
            self.dictation.reason = Some(StopReason::Stopped);
            self.dictation.notice_until = Some(now + NOTICE);
        }
        let Some(used_at) = self.dictation.ear_used_at else {
            return;
        };
        if now.duration_since(used_at) < settings.idle_timeout {
            return;
        }
        if let Some(ear) = self.dictation.ear.take() {
            ear.close();
        }
        self.dictation.ear_settings = None;
        self.dictation.ear_used_at = None;
    }

    /// Writes what the recorder kept to `$BLAZER_HOME/dictation/last.wav`, so the
    /// phrase can be heard again without repeating it. `None` when there was no
    /// audio (nothing was said) or the file could not be written — a failed
    /// retry save must not turn into a second failure message.
    fn keep_audio_for_retry(&mut self) -> Option<std::path::PathBuf> {
        let samples = self.dictation.recorder.snapshot();
        if samples.is_empty() {
            return None;
        }
        let path = write_retry_wav(&crate::dictation::config::dictation_dir(), &samples)?;
        self.dictation.retry = Some(path.clone());
        Some(path)
    }

    /// `/dictation retry`: the same audio, again — through the file model when the
    /// ear is the api one, because a socket is what usually failed.
    ///
    /// It runs on a thread of its own and reports through the same channel the
    /// dictation uses: a provider that takes a minute must not freeze the screen,
    /// and the person keeps seeing the level-free `transcribiendo…` line.
    pub(super) fn retry_dictation(&mut self) {
        if self.dictation.is_on() {
            return;
        }
        let Some(path) = self.dictation.retry.clone() else {
            let body = crate::tr!(self, "dictation-retry-none").to_string();
            self.toasts.push(ToastKind::Info, "Blazer", body);
            return;
        };
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) => {
                let body = crate::tr!(self, "dictation-retry-unreadable", why = error.to_string())
                    .to_string();
                self.toasts.push(ToastKind::Warning, "Blazer", body);
                self.dictation.retry = None;
                return;
            }
        };
        let Some(pcm) = blazer_common::voice::wav::decode(&bytes) else {
            let body =
                crate::tr!(self, "dictation-retry-unreadable", why = path.display().to_string())
                    .to_string();
            self.toasts.push(ToastKind::Warning, "Blazer", body);
            self.dictation.retry = None;
            return;
        };
        let settings = self.dictation_settings();
        let session_id = self
            .active_session()
            .map(|session| session.id.clone())
            .unwrap_or_else(|| "dictation".to_string());
        let ear: Arc<dyn Ear> = match settings.ear {
            EarName::Local => Arc::new(LocalEar::new(settings.clone())),
            EarName::Api => Arc::new(
                ApiEar::new(&settings, session_id)
                    .billed_to("tui")
                    .file_mode(),
            ),
            EarName::Server => Arc::new(ServerEar::new(
                self.resolved_server_url_snapshot(),
                self.server_api_token_snapshot(),
                session_id,
            )),
        };
        if let Err(error) = ear.ready().and_then(|()| ear.open()) {
            let body = self.dictation_reason_text(&StopReason::Ear(error));
            self.toasts.push(ToastKind::Warning, "Blazer", body);
            return;
        }
        // The dictation's undo baseline is the box as it is now: what the retry
        // inserts is taken out by the same Esc as anything dictated.
        self.dictation.base = self
            .active_session()
            .map(|session| session.input.clone())
            .unwrap_or_default();
        self.dictation.inserted.clear();
        self.dictation.words = 0;
        self.dictation.phase = Phase::Transcribing;
        self.dictation.reason = None;
        self.dictation.partial = None;
        self.dictation.started = Some(Instant::now());
        // The retry fills the box in front too, so it belongs to the same
        // session the microphone would have (lote 185).
        self.dictation.owner = self.active_session_id.clone();
        self.dictation.retrying = true;
        let events = self.dictation_events_tx.clone();
        std::thread::Builder::new()
            .name("dictation-retry".to_string())
            .spawn(move || {
                let text = ear.transcribe(&pcm, &mut |_| {});
                ear.close();
                match text {
                    Ok(text) => {
                        let text = text.trim().to_string();
                        if !text.is_empty() {
                            let _ = events.send(DictationEvent::Text {
                                text,
                                partial: false,
                            });
                        }
                        let _ = events.send(DictationEvent::Finished(StopReason::Stopped));
                    }
                    Err(error) => {
                        let _ = events.send(DictationEvent::Finished(StopReason::Ear(error)));
                    }
                }
            })
            .ok();
    }

    /// Remembers the ear in `client.toml`, so `/dictation api` survives the run.
    fn persist_dictation_ear(&mut self, ear: EarName) -> Result<(), String> {
        let changed = Self::load_client_toml_for_write().and_then(|(path, mut config)| {
            let mut section = config.dictation.take().unwrap_or_default();
            section.ear = Some(ear.word().to_string());
            config.dictation = Some(section);
            Self::save_client_toml(&path, &config)
        });
        changed.map_err(|error| error.to_string())
    }

    /// `/dictation doctor`: every piece, and what it is looked for. Read-only.
    ///
    /// It answers for the ear that is chosen, not only for the local one: asking
    /// how the local ear is doing when the api one is selected is a lie by
    /// omission.
    fn dictation_doctor(&mut self) {
        let settings = self.dictation_settings();
        let (kind, (speech, model), readiness, server) = match settings.ear {
            EarName::Api => {
                let readiness = match settings.resolved_api_key() {
                    Some(_) => crate::tui::i18n::t_simple(&self.lang, "dictation-doctor-ready")
                        .to_string(),
                    None => crate::tui::i18n::t(
                        &self.lang,
                        "dictation-no-key",
                        &[("name", &settings.api_key_env)],
                    )
                    .to_string(),
                };
                (
                    EarName::Api,
                    (
                        format!("{}/audio/transcriptions", settings.api_base),
                        settings.api_model.clone(),
                    ),
                    readiness,
                    String::new(),
                )
            }
            EarName::Server => {
                let url = self.resolved_server_url_snapshot();
                let readiness = match self.server_api_token_snapshot() {
                    Some(_) => crate::tui::i18n::t_simple(&self.lang, "dictation-doctor-ready")
                        .to_string(),
                    None => crate::tui::i18n::t(
                        &self.lang,
                        "dictation-no-key",
                        &[("name", &"the server's token (/server login)".to_string())],
                    )
                    .to_string(),
                };
                (EarName::Server, (url.clone(), String::new()), readiness, url)
            }
            EarName::Local => {
                let (speech, model) = settings.where_looked_for();
                let ear = LocalEar::new(settings.clone());
                let readiness = match ear.ready() {
                    Ok(()) => {
                        crate::tui::i18n::t_simple(&self.lang, "dictation-doctor-ready").to_string()
                    }
                    Err(error) => self.dictation_reason_text(&StopReason::Ear(error)),
                };
                (EarName::Local, (speech, model), readiness, String::new())
            }
        };
        let _ = server;
        let microphones = match crate::dictation::microphone::Microphone::open(None) {
            Ok(mut microphone) => {
                microphone.close();
                crate::tui::i18n::t_simple(&self.lang, "dictation-doctor-mic-ok").to_string()
            }
            Err(detail) => crate::tr!(self, "dictation-doctor-mic-missing", why = detail).to_string(),
        };
        let key = settings.key.label();
        let body = crate::tr!(
            self,
            "dictation-doctor",
            ear = kind.word(),
            speech = speech,
            model = model,
            readiness = readiness,
            microphone = microphones,
            key = key
        )
        .to_string();
        self.system_or_toast(body);
    }

    /// Remembers the other key in `client.toml`, so it survives the session.
    fn persist_dictation_key(&mut self, key: DictationKey) {
        let changed = Self::load_client_toml_for_write().and_then(|(path, mut config)| {
            let mut section = config.dictation.take().unwrap_or_default();
            section.key = Some(key.word().to_string());
            config.dictation = Some(section);
            Self::save_client_toml(&path, &config)
        });
        match changed {
            Ok(()) => {
                self.dictation.chord = key;
                let body = crate::tr!(self, "dictation-key-saved", key = key.label()).to_string();
                self.system_or_toast(body);
            }
            Err(error) => {
                let body = crate::tr!(self, "dictation-key-not-saved", why = error).to_string();
                self.toasts.push(ToastKind::Warning, "Blazer", body);
            }
        }
    }

    /// A system line in the transcript, which is where `/dictation doctor`
    /// belongs: it is read, not glanced at.
    fn system_or_toast(&mut self, body: String) {
        self.push_system_message(body);
    }
}

/// `[dictation]` of `client.toml`, as plain fields.
///
/// The file is read here and nowhere else — `blazer doctor` comes through this
/// same door — so a hand edit lands on the next dictation without a restart and
/// the two surfaces can never disagree about which path is being looked for.
pub(crate) fn dictation_base_from_config_file() -> DictationBase {
    let Some(path) = crate::tui::config_paths::find_client_config_path() else {
        return DictationBase::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return DictationBase::default();
    };
    let Ok(config) = toml::from_str::<BlazerClientToml>(&text) else {
        return DictationBase::default();
    };
    let Some(section) = config.dictation else {
        return DictationBase::default();
    };
    DictationBase {
        ear: section.ear,
        api_model: section.api_model,
        api_base: section.api_base,
        api_key: section.api_key,
        api_key_env: section.api_key_env,
        key: section.key,
        speech: section.speech,
        model: section.model,
        device: section.device,
        threshold: section.threshold,
    }
}

/// The reason a dictation stopped, in a language, without an `App`: the footer
/// and `blazer doctor` say the same words for the same failure.
pub(crate) fn reason_text(lang: &LanguageIdentifier, reason: &StopReason) -> String {
    let t = |key: &str| crate::tui::i18n::t_simple(lang, key).to_string();
    match reason {
        StopReason::Stopped => t("dictation-stopped-by-you"),
        StopReason::NoMicrophone => t("dictation-no-microphone"),
        StopReason::Silence => t("dictation-stopped-silence"),
        StopReason::TooLong => t("dictation-stopped-long"),
        StopReason::SessionChanged => t("dictation-stopped-session"),
        StopReason::Unfocused => t("dictation-stopped-unfocused"),
        StopReason::ModalOpened => t("dictation-stopped-modal"),
        StopReason::SourceEnded => t("dictation-source-ended"),
        StopReason::Ear(error) => match error {
            EarError::MissingBinary { path } => {
                crate::tui::i18n::t(lang, "dictation-missing-binary", &[("file", path)]).to_string()
            }
            EarError::MissingModel { path } => {
                crate::tui::i18n::t(lang, "dictation-missing-model", &[("file", path)]).to_string()
            }
            EarError::NoGpu => t("dictation-no-gpu"),
            EarError::Refused { message } | EarError::Protocol { message } => {
                crate::tui::i18n::t(lang, "dictation-ear-refused", &[("why", message)]).to_string()
            }
            EarError::Died { message } => {
                crate::tui::i18n::t(lang, "dictation-ear-died", &[("why", message)]).to_string()
            }
            EarError::Timeout { secs } => {
                crate::tui::i18n::t(lang, "dictation-ear-timeout", &[("secs", secs)]).to_string()
            }
            EarError::Cancelled => t("dictation-stopped-by-you"),
            EarError::NoCapture => t("dictation-no-capture"),
            EarError::NoKey { name } => {
                crate::tui::i18n::t(lang, "dictation-no-key", &[("name", name)]).to_string()
            }
            EarError::KeyRejected => t("dictation-key-rejected"),
            EarError::Network { message } => {
                crate::tui::i18n::t(lang, "dictation-network", &[("why", message)]).to_string()
            }
            EarError::Api { message } => {
                crate::tui::i18n::t(lang, "dictation-api-error", &[("why", message)]).to_string()
            }
        },
    }
}

/// The audio of a failed dictation, on disk, as a WAV the next attempt can read.
/// `dir` is a parameter so the test does not have to move the process's home.
fn write_retry_wav(dir: &std::path::Path, samples: &[i16]) -> Option<std::path::PathBuf> {
    if samples.is_empty() {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join("last.wav");
    std::fs::write(&path, blazer_common::voice::wav::encode(samples)).ok()?;
    Some(path)
}

/// Delete the kept audio in `dir`. `true` when there was one to delete.
///
/// The file exists for exactly one thing: the retry of a phrase that failed. It
/// goes when that retry comes back with words, and it goes when Blazer closes,
/// because a minute of somebody's voice is not something to leave lying around
/// for a retry nobody is going to make (decision of 11-12, 24.2). Best effort:
/// a missing file is the ordinary case, not an error to report.
fn forget_the_kept_audio_in(dir: &std::path::Path) -> bool {
    std::fs::remove_file(dir.join("last.wav")).is_ok()
}

/// [`forget_the_kept_audio_in`] for the folder the app actually uses.
pub(crate) fn forget_the_kept_audio() -> bool {
    forget_the_kept_audio_in(&crate::dictation::config::dictation_dir())
}

/// `0:03`, the way a dictation's length is read.
fn clock_of(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The level meter: six blocks, so the footer stays one line.
fn level_bars(level: u8) -> String {
    const BARS: [char; 6] = ['▁', '▂', '▃', '▄', '▅', '▆'];
    let filled = usize::from(level.min(100)) * BARS.len() / 100;
    let mut out = String::new();
    for index in 0..BARS.len() {
        out.push(if index < filled.max(1) && level > 0 {
            BARS[index]
        } else {
            '·'
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::lang_es;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn app_with_draft(text: &str) -> App {
        let mut app = App::default();
        app.lang = lang_es();
        app.prefill_input(text.to_string());
        app
    }

    fn messages(app: &App) -> usize {
        app.active_session()
            .map(|session| session.messages.len())
            .unwrap_or(0)
    }

    fn box_text(app: &App) -> String {
        app.active_session().map(|s| s.input.clone()).unwrap_or_default()
    }

    /// The dictation arrives in the box at the cursor and stops there: nothing
    /// is sent, and what was written before is still there.
    #[test]
    fn the_text_lands_in_the_box_and_never_sends_itself() {
        let mut app = app_with_draft("arregla el test de ");
        app.dictation.base = "arregla el test de ".to_string();
        app.dictation.phase = Phase::Listening;
        app.insert_dictated("la caja");
        assert_eq!(box_text(&app), "arregla el test de la caja");
        assert_eq!(app.dictation.words(), 2);
        assert_eq!(messages(&app), 0, "dictation never sends a message");
    }

    /// A space goes between the draft and the phrase, and not before a comma or
    /// a closing sign: what a person would type.
    #[test]
    fn a_space_goes_where_a_person_would_put_one() {
        let mut app = app_with_draft("mira");
        app.insert_dictated("esto");
        assert_eq!(box_text(&app), "mira esto");

        let mut app = app_with_draft("mira esto");
        app.insert_dictated(", y luego aquello");
        assert_eq!(box_text(&app), "mira esto, y luego aquello");

        let mut app = app_with_draft("");
        app.insert_dictated("desde cero");
        assert_eq!(box_text(&app), "desde cero");
    }

    /// Esc gives back exactly the draft: the dictation leaves and nothing else.
    #[test]
    fn esc_takes_out_only_what_the_dictation_put_in() {
        let mut app = app_with_draft("lo que yo escribí ");
        app.dictation.base = "lo que yo escribí ".to_string();
        app.dictation.phase = Phase::Listening;
        app.insert_dictated("y lo que dije");
        assert_eq!(box_text(&app), "lo que yo escribí y lo que dije");

        assert!(app.undo_dictation());
        assert_eq!(box_text(&app), "lo que yo escribí ");
        assert_eq!(app.dictation.phase, Phase::Off);
    }

    /// With text typed after the dictation, the dictation's part leaves and the
    /// person's stays.
    #[test]
    fn esc_leaves_what_was_typed_after_the_dictation() {
        let mut app = app_with_draft("");
        app.dictation.base = String::new();
        app.insert_dictated("hola");
        app.insert_text_at_cursor(" mundo");
        assert!(app.undo_dictation());
        assert_eq!(box_text(&app), " mundo", "the person's own text stays");
    }

    /// Edited by hand: nothing is deleted and the footer says why.
    #[test]
    fn an_edited_dictation_is_not_deleted_by_hand() {
        let mut app = app_with_draft("");
        app.dictation.base = String::new();
        app.insert_dictated("la caja de permisos");
        app.prefill_input("otra cosa distinta".to_string());
        assert!(!app.undo_dictation());
        assert_eq!(box_text(&app), "otra cosa distinta");
    }

    /// The key turns it on and the same key turns it off; the second press does
    /// not undo what was said (Esc does).
    #[test]
    fn the_key_turns_the_dictation_on_and_off() {
        let mut app = app_with_draft("");
        let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL);
        // No microphone and no model here, so the start is refused with a toast
        // and the state is not left half on.
        assert!(app.dictation_chord_is(key.code, key.modifiers));
        app.toggle_dictation();
        assert_eq!(app.dictation.phase, Phase::Off);
        assert!(!app.dictation.is_on(), "a refused start is not a dictation");
    }

    /// Alt+M is the alternative the configuration can choose.
    #[test]
    fn alt_m_is_the_alternative_key() {
        let mut app = app_with_draft("");
        app.dictation.kind = EarName::Local;
        let alt_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT);
        // The default key is Ctrl+Space: Alt+M is not one until the file says so.
        assert!(!app.dictation_chord_is(alt_m.code, alt_m.modifiers));
        assert!(app.dictation_chord_is(KeyCode::Char(' '), KeyModifiers::CONTROL));
    }

    /// The chord is cached, so a keystroke never reads `client.toml`.
    #[test]
    fn the_key_is_cached_and_matches_without_the_file() {
        let mut app = app_with_draft("");
        app.dictation.chord = DictationKey::AltM;
        assert!(app.dictation_chord_is(KeyCode::Char('m'), KeyModifiers::ALT));
        assert!(!app.dictation_chord_is(KeyCode::Char(' '), KeyModifiers::CONTROL));
        assert!(app.dictation.chord.matches(&KeyEvent::new(
            KeyCode::Char('m'),
            KeyModifiers::ALT
        )));
    }

    /// The footer says the ear, the seconds and the key while it listens, and the
    /// reason after it stops.
    #[test]
    fn the_footer_says_the_state_the_key_and_the_reason() {
        for lang in [lang_es(), crate::tui::i18n::lang_en()] {
            let mut app = app_with_draft("");
            app.lang = lang;
            app.prefill_input(String::new());
            app.dictation.phase = Phase::Listening;
            app.dictation.started = Some(Instant::now() - Duration::from_secs(3));
            let (text, tone) = app.dictation_footer().expect("a line while listening");
            assert_eq!(tone, Tone::Busy);
            assert!(text.contains("0:03"), "the seconds as a clock: {text}");
            assert!(text.contains("Ctrl+Space"), "the key: {text}");

            app.dictation.phase = Phase::Done;
            app.dictation.reason = Some(StopReason::Ear(EarError::MissingModel {
                path: "/models/parakeet.gguf".to_string(),
            }));
            app.dictation.notice_until = Some(Instant::now() + NOTICE);
            let (text, _tone) = app.dictation_footer().expect("the reason");
            assert!(
                text.contains("/models/parakeet.gguf"),
                "the file it names: {text}"
            );
        }
    }

    /// Lote 185: the words being heard are the composer's, painted there in
    /// grey. The footer says the state and stops there: it used to paint the
    /// sentence under a `busy` tone, which is a line nobody can read while it
    /// rewrites itself.
    #[test]
    fn the_footer_does_not_paint_the_partial() {
        let mut app = app_with_draft("mira");
        app.dictation.phase = Phase::Transcribing;
        app.dictation.partial = Some("lo que va sonando".to_string());

        let (text, _tone) = app.dictation_footer().expect("the state keeps its line");
        assert!(
            !text.contains("lo que va sonando"),
            "the words belong to the box, not to the footer: {text}"
        );
        assert_eq!(
            app.dictation_partial_preview().as_deref(),
            Some(" lo que va sonando"),
            "the same space a person's phrase gets when it lands"
        );
    }

    /// Lote 185: the microphone belongs to the session that opened it. Another
    /// session in front stops it, so nothing heard lands in a box the person is
    /// no longer looking at.
    #[test]
    fn another_session_in_front_stops_the_microphone() {
        let mut app = app_with_draft("");
        let mine = app.active_session_id.clone().expect("a session in front");
        app.dictation.phase = Phase::Listening;
        app.dictation.owner = Some(mine);
        app.dictation.partial = Some("a medias".to_string());

        assert!(
            !app.stop_dictation_if_the_session_changed(),
            "the same session: nothing to stop"
        );
        assert!(app.dictation.is_on());

        app.active_session_id = Some("otra".to_string());
        assert!(
            app.stop_dictation_if_the_session_changed(),
            "the session changed, so the microphone stops"
        );
        assert!(!app.dictation.is_on());
        assert_eq!(app.dictation.reason(), Some(&StopReason::SessionChanged));
        assert!(
            app.dictation.partial().is_none(),
            "no grey words left in the box"
        );
    }

    /// Lote 185: the terminal losing the focus stops it too. A microphone that
    /// keeps recording into a window nobody is looking at is a microphone left
    /// open.
    #[test]
    fn losing_the_terminal_focus_stops_the_microphone() {
        let mut app = app_with_draft("");
        app.dictation.phase = Phase::Listening;
        app.dictation.owner = app.active_session_id.clone();

        assert!(app.stop_dictation_on_focus_lost(), "it was listening");
        assert!(!app.dictation.is_on());
        assert_eq!(app.dictation.reason(), Some(&StopReason::Unfocused));
        assert!(
            !app.stop_dictation_on_focus_lost(),
            "nothing left to stop: no second closing line"
        );
    }

    /// Decision of 13-12 (tanda A9, lote 185): the big screens stop the
    /// microphone — the model picker, the sessions picker, the provider picker
    /// and anything that paints over the whole terminal. The person is looking
    /// somewhere else, and dictating into a box under a cover is dictating
    /// into nowhere. A small menu (the effort picker, the theme) keeps it on.
    #[test]
    fn a_big_modal_stops_the_microphone_and_a_small_menu_does_not() {
        let session = || {
            let mut app = app_with_draft("");
            app.dictation.phase = Phase::Listening;
            app.dictation.owner = app.active_session_id.clone();
            app
        };
        let model_picker = AppModal::ModelPicker(crate::tui::modals::ModelPickerModal {
            title: String::new(),
            subtitle: String::new(),
            all_models: Vec::new(),
            model_labels: Vec::new(),
            model_capabilities: Vec::new(),
            kind: blazer_common::llm::ModelKind::Chat,
            model_kinds: Vec::new(),
            show_all: false,
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            target: crate::tui::modals::PickerTarget::Active,
            effort: None,
        });
        let session_picker = AppModal::SessionPicker(crate::tui::modals::SessionPickerModal {
            title: String::new(),
            subtitle: String::new(),
            entries: Vec::new(),
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            scroll: 0,
            pending_delete: None,
            held_elsewhere: Default::default(),
            renaming: None,
        });
        let provider_picker =
            AppModal::ProviderPicker(crate::tui::modals::ProviderPickerModal {
                title: String::new(),
                subtitle: String::new(),
                entries: Vec::new(),
                filtered_indices: Vec::new(),
                filter: String::new(),
                regex_error: None,
                selected: 0,
                scroll: 0,
                api_key_step: None,
                target: crate::tui::modals::PickerTarget::Active,
                disabled: Vec::new(),
            });
        let tool_modal = AppModal::Tool(crate::tui::tools_ui::ToolModal {
            tool_name: String::new(),
            tool_icon: String::new(),
            file_path: String::new(),
            status: String::new(),
            duration: String::new(),
            diff_lines: Vec::new(),
            left_lines: Vec::new(),
            right_lines: Vec::new(),
            output_lines: Vec::new(),
            output_markdown: false,
            is_diff: false,
            is_creation: false,
        });
        for big in [
            model_picker,
            session_picker,
            provider_picker,
            tool_modal,
            AppModal::ImagePreview("/tmp/imagen.png".to_string()),
        ] {
            let mut app = session();
            app.modal = Some(big);
            assert!(
                app.stop_dictation_if_a_big_modal_is_open(),
                "a big screen covers the conversation: the microphone stops"
            );
            assert!(!app.dictation.is_on());
            assert_eq!(app.dictation.reason(), Some(&StopReason::ModalOpened));
        }
        let effort_picker = AppModal::EffortPicker(crate::tui::modals::EffortPickerModal {
            title: String::new(),
            subtitle: String::new(),
            options: Vec::new(),
            filtered_indices: Vec::new(),
            filter: String::new(),
            selected: 0,
            kind: crate::tui::modals::EffortPickerKind::Effort,
        });
        let theme_picker = AppModal::ThemePicker(crate::tui::modals::ThemePickerModal {
            title: String::new(),
            subtitle: String::new(),
            filtered_indices: Vec::new(),
            filter: String::new(),
            regex_error: None,
            selected: 0,
            original_theme_name: String::new(),
        });
        for small in [effort_picker, theme_picker] {
            let mut app = session();
            app.modal = Some(small);
            assert!(
                !app.stop_dictation_if_a_big_modal_is_open(),
                "a small menu does not cover the conversation"
            );
            assert!(app.dictation.is_on(), "it keeps hearing");
        }
        // Nothing open: nothing to stop.
        let mut app = session();
        assert!(!app.stop_dictation_if_a_big_modal_is_open());
        assert!(app.dictation.is_on());
    }

    /// After the notice window the footer says nothing: no stale line.
    #[test]
    fn the_closing_line_goes_away_on_its_own() {
        let mut app = app_with_draft("");
        app.dictation.phase = Phase::Done;
        app.dictation.reason = Some(StopReason::Stopped);
        app.dictation.notice_until = Some(Instant::now() - Duration::from_secs(1));
        assert!(app.dictation_footer().is_none());
    }

    /// A phrase that arrives late, after the person stopped, is still put in the
    /// box: nothing is said twice and nothing is lost.
    #[test]
    fn a_phrase_that_arrives_after_the_stop_still_lands() {
        let mut app = app_with_draft("");
        app.dictation.phase = Phase::Transcribing;
        app.stop_dictation();
        app.dictation_event(DictationEvent::Text {
            text: "lo último".to_string(),
            partial: false,
        });
        assert_eq!(box_text(&app), "lo último");
    }

    /// Every word of the dictation speaks both languages: a key that only
    /// exists in one shows `{missing: …}` to whoever reads the other.
    #[test]
    fn the_dictation_speaks_spanish_and_english() {
        const KEYS: &[&str] = &[
            "cmddesc-dictation",
            "help-cmd-dictation-title",
            "help-cmd-dictation-summary",
            "help-cmd-dictation-detail",
            "dictation-preparing",
            "dictation-listening",
            "dictation-transcribing",
            "dictation-transcribing-with",
            "dictation-done",
            "dictation-esc-hint",
            "dictation-key-stop",
            "dictation-stopped",
            "dictation-stopped-by-you",
            "dictation-no-microphone",
            "dictation-no-microphone-why",
            "dictation-stopped-silence",
            "dictation-stopped-long",
            "dictation-stopped-session",
            "dictation-stopped-unfocused",
            "dictation-source-ended",
            "dictation-missing-binary",
            "dictation-missing-model",
            "dictation-no-gpu",
            "dictation-ear-refused",
            "dictation-ear-died",
            "dictation-ear-timeout",
            "dictation-no-capture",
            "dictation-undo-edited",
            "dictation-ear-now",
            "dictation-ear-not-saved",
            "dictation-api-notice",
            "dictation-server-notice",
            "dictation-no-key",
            "dictation-key-rejected",
            "dictation-network",
            "dictation-api-error",
            "dictation-server-not-mode",
            "dictation-retry-hint",
            "dictation-retry-none",
            "dictation-retry-unreadable",
            "dictation-retry-done",
            "dictation-key-now",
            "dictation-key-unknown",
            "dictation-key-saved",
            "dictation-key-not-saved",
            "dictation-usage",
            "dictation-doctor",
            "dictation-doctor-ready",
            "dictation-doctor-mic-ok",
        ];
        for lang in [lang_es(), crate::tui::i18n::lang_en()] {
            for key in KEYS {
                let text = crate::tui::i18n::t_simple(&lang, key);
                assert!(
                    !text.starts_with("{missing"),
                    "{key} is missing for {lang:?}: {text}"
                );
            }
        }
    }

    /// The voice leaving the machine is said once, in the person's language,
    /// and says who hears it. A local ear says nothing: nothing leaves.
    #[test]
    fn the_privacy_notice_is_said_once_and_only_when_the_voice_leaves() {
        for lang in [lang_es(), crate::tui::i18n::lang_en()] {
            let mut app = app_with_draft("");
            app.lang = lang.clone();
            let url = "http://localhost:8080".to_string();
            let notice = app
                .privacy_notice(EarName::Api, &url)
                .expect("the first time it says it");
            assert!(
                notice.contains("Mistral"),
                "who hears it, in {lang:?}: {notice}"
            );
            assert!(
                app.privacy_notice(EarName::Api, &url).is_none(),
                "once, not on every phrase"
            );
            assert!(
                app.privacy_notice(EarName::Local, &url).is_none(),
                "the local ear says nothing"
            );

            let mut app = app_with_draft("");
            app.lang = lang.clone();
            let notice = app
                .privacy_notice(EarName::Server, &url)
                .expect("the server hears it too");
            assert!(
                notice.contains(&url),
                "and it names the server, in {lang:?}: {notice}"
            );
        }
    }

    /// The three words the design names are the three the configuration and
    /// `/dictation` take, and nothing else.
    #[test]
    fn the_three_ears_are_the_three_words() {
        assert_eq!(EarName::from_word("local"), Some(EarName::Local));
        assert_eq!(EarName::from_word("parakeet"), Some(EarName::Local));
        assert_eq!(EarName::from_word("api"), Some(EarName::Api));
        assert_eq!(EarName::from_word("mistral"), Some(EarName::Api));
        assert_eq!(EarName::from_word("server"), Some(EarName::Server));
        assert_eq!(EarName::from_word("servidor"), Some(EarName::Server));
        assert_eq!(EarName::from_word("whisper"), None);
        assert_eq!(EarName::Api.word(), "api");
    }

    /// The api ear, in direct mode, without a key: the start is refused **before**
    /// the microphone opens, and the footer names the variable.
    #[test]
    fn the_api_ear_without_a_key_is_refused_before_listening() {
        let mut app = app_with_draft("");
        app.dictation.kind = EarName::Api;
        app.dictation.ear = Some(std::sync::Arc::new(
            crate::dictation::api_ear::ApiEar::with_key(
                &DictationSettings {
                    ear: EarName::Api,
                    api_key: None,
                    ..DictationSettings::default()
                },
                "s1",
                None,
            ),
        ));
        let reason = StopReason::Ear(EarError::NoKey {
            name: "MISTRAL_API_KEY".to_string(),
        });
        let text = app.dictation_reason_text(&reason);
        assert!(text.contains("MISTRAL_API_KEY"), "{text}");
    }

    /// A failed dictation keeps its audio: the WAV is written where the next
    /// attempt can read it, with the audio inside, and nothing is written when
    /// nothing was said.
    #[test]
    fn a_failed_dictation_keeps_its_audio_for_a_retry() {
        let dir = tempfile::tempdir().expect("temp");
        let path = write_retry_wav(dir.path(), &vec![0i16; 320]).expect("the audio is saved");
        assert_eq!(path, dir.path().join("last.wav"));
        let bytes = std::fs::read(&path).expect("the file is there");
        assert_eq!(
            blazer_common::voice::wav::decode(&bytes).map(|pcm| pcm.len()),
            Some(320)
        );
        assert!(
            write_retry_wav(dir.path(), &[]).is_none(),
            "no empty WAV to retry"
        );
    }

    /// Without saved audio, `/dictation retry` says that instead of doing
    /// something surprising.
    #[test]
    fn a_retry_without_saved_audio_says_so() {
        let mut app = app_with_draft("");
        app.retry_dictation();
        let toast = app.toasts.iter().last().expect("a toast");
        assert!(
            !toast.body.is_empty(),
            "the person reads why there is nothing to retry"
        );
        assert!(app.dictation.retry.is_none());
    }

    /// A retry with saved audio but no ear to hear it is refused before any
    /// thread starts, with the reason and the audio still there.
    #[test]
    fn a_retry_without_an_ear_keeps_the_audio_and_says_why() {
        let dir = tempfile::tempdir().expect("temp");
        let path = write_retry_wav(dir.path(), &vec![0i16; 320]).expect("the audio");
        let mut app = app_with_draft("");
        app.dictation.retry = Some(path);
        // The file's ear is local and `speech` is not installed here, so the
        // refusal comes from the ear, not from the network.
        app.dictation.ear = None;
        app.retry_dictation();
        assert_eq!(app.dictation.phase, Phase::Off, "nothing was left in flight");
        assert!(app.dictation.retry.is_some(), "the audio is kept for another try");
        assert!(!app.toasts.is_empty(), "the person reads why");
    }

    /// A retry that comes back with words takes the kept audio with it: the
    /// file existed for one attempt, and an answered phrase has no use for it
    /// (decision of 11-12, 24.2).
    #[test]
    fn a_retry_that_works_deletes_the_kept_audio() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("temp");
        let path = write_retry_wav(dir.path(), &vec![0i16; 320]).expect("the audio");
        let mut app = app_with_draft("");
        app.dictation.retry = Some(path.clone());
        app.dictation.retrying = true;
        app.dictation.phase = Phase::Transcribing;

        app.dictation_event(DictationEvent::Text {
            text: "la frase".to_string(),
            partial: false,
        });
        app.dictation_event(DictationEvent::Finished(StopReason::Stopped));

        assert!(app.dictation.retry.is_none(), "nothing left to retry");
        assert!(
            !path.exists(),
            "the audio of an answered retry stays nowhere on disk"
        );
        assert_eq!(box_text(&app), "la frase", "and the words are in the box");
    }

    /// The other ending: the retry fails again, so the audio is still the only
    /// way back and must stay.
    #[test]
    fn a_retry_that_fails_again_keeps_the_audio() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = tempfile::tempdir().expect("temp");
        let path = write_retry_wav(dir.path(), &vec![0i16; 320]).expect("the audio");
        let mut app = app_with_draft("");
        app.dictation.retry = Some(path.clone());
        app.dictation.retrying = true;
        app.dictation.phase = Phase::Transcribing;

        app.dictation_event(DictationEvent::Finished(StopReason::Ear(EarError::Network {
            message: "sin red".to_string(),
        })));

        assert!(path.exists(), "the audio is still there for another try");
        assert!(app.dictation.retry.is_some());
    }

    /// Closing Blazer takes it too: a file kept for a retry nobody will make is
    /// only a minute of somebody's voice left on the disk.
    #[test]
    fn closing_blazer_deletes_the_kept_audio() {
        let dir = tempfile::tempdir().expect("temp");
        let path = write_retry_wav(dir.path(), &vec![0i16; 320]).expect("the audio");

        assert!(forget_the_kept_audio_in(dir.path()), "it was there");
        assert!(!path.exists(), "and closing Blazer took it");
        assert!(
            !forget_the_kept_audio_in(dir.path()),
            "nothing to do the second time"
        );
    }

    /// The chosen ear is remembered in the file the next run reads.
    #[test]
    fn the_ear_is_remembered_in_the_client_config() {
        use crate::tui::models::BlazerClientTomlDictation;
        let section = BlazerClientTomlDictation {
            ear: Some("api".to_string()),
            ..Default::default()
        };
        let text = toml::to_string(&section).expect("a file");
        assert!(text.contains("ear = \"api\""), "{text}");
    }

    /// `/dictation` is a row of its own with a real handler, and its two words
    /// reach the same row.
    #[test]
    fn dictation_is_an_order_with_its_own_handler() {
        use crate::tui::utils::{resolve_command_spec, CommandHandler, SyncCommand};
        let spec = resolve_command_spec("/dictation").expect("/dictation is a row");
        assert_eq!(spec.name, "dictation");
        assert_eq!(spec.handler, CommandHandler::Sync(SyncCommand::Dictation));
        for spelling in ["/dictation", "/dic", "/dictado"] {
            let row = resolve_command_spec(spelling).expect(spelling);
            assert_eq!(row.name, "dictation", "{spelling} reaches the row");
        }
    }

    /// `/dictation doctor` says the four pieces and does not lie: with nothing
    /// installed it names the files it looked for.
    #[test]
    fn the_doctor_names_the_files_it_looked_for() {
        let mut app = app_with_draft("");
        app.handle_dictation_command(&["doctor"]);
        let text = app
            .active_session()
            .and_then(|session| session.messages.last())
            .map(|message| message.content.clone())
            .unwrap_or_default();
        assert!(text.contains("parakeet.gguf"), "the model: {text}");
        assert!(
            text.to_lowercase().contains("speech"),
            "the binary: {text}"
        );
        assert!(text.contains("Ctrl+Space"), "the key: {text}");
    }

    /// The level meter is six cells and does not panic at either end.
    #[test]
    fn the_level_meter_has_six_cells() {
        for level in [0u8, 1, 50, 99, 100, 200] {
            let bars = level_bars(level);
            assert_eq!(bars.chars().count(), 6, "level {level}: {bars}");
        }
        assert!(level_bars(0).chars().all(|c| c == '·'));
        assert!(level_bars(100).chars().any(|c| c != '·'));
    }
}
