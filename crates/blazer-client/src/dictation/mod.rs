//! Dictation: speak, and the text lands in the composer.
//!
//! Three pieces, and only the first one knows how the text is made:
//!
//! - [`Ear`] turns one closed phrase of audio into text. [`local_ear::LocalEar`]
//!   is the one this lot ships (Parakeet TDT 0.6B v3 through speech.cpp, one
//!   `speech worker` process alive for the whole session); lot 137 adds the API
//!   ear (Voxtral realtime) and one that sends the audio to the server in server
//!   mode, behind this same trait, and the TUI does not change.
//! - [`AudioSource`] is where the audio comes from: [`microphone::Microphone`]
//!   (cpal, in this process) or, in the tests, a WAV file and a fake.
//! - [`session::Session`] joins the two: it reads the source, [`vad`] cuts the
//!   phrases, each closed phrase goes to the ear, and the text comes back to the
//!   TUI as a [`DictationEvent`].
//!
//! Nothing here sends anything, ever: the text is handed to the composer and the
//! person decides. Nothing here talks to the network: the local ear runs a
//! process on this machine and the microphone is a device on this machine.
//!
//! Configured paths, never this machine's: [`config::DictationSettings`] reads
//! `[dictation]` from `client.toml` and `BLAZER_*` overrides, and
//! `$BLAZER_HOME/dictation/` is the default place for the binary and the model.
//! When something is missing, [`Ear::ready`] names the file.

use std::fmt;

pub(crate) mod config;
pub(crate) mod local_ear;
pub(crate) mod microphone;
pub(crate) mod session;
pub(crate) mod vad;
#[cfg(test)]
pub(crate) mod test_support;

pub(crate) use microphone::{AudioSource, Reading};

/// Which ear is doing the listening. The TUI shows it and `/dictation` names it;
/// it is also the word the footer and the `/dictation` answer use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// `Api` and `Server` are the two ears lot 137 adds; naming them here is the
// contract that keeps the TUI from having to learn them later.
#[allow(dead_code)]
pub(crate) enum EarName {
    /// Parakeet on this machine, through speech.cpp.
    Local,
    /// A provider over the network (lot 137).
    Api,
    /// The server, which holds the key (lot 137, decision b).
    Server,
}

impl EarName {
    /// The word the person types: `/dictation local|api|server`, and the word the
    /// footer uses.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Api => "api",
            Self::Server => "server",
        }
    }

    /// The ear `/dictation <word>` picks, if the word is one.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "local" => Some(Self::Local),
            "api" => Some(Self::Api),
            "server" | "servidor" => Some(Self::Server),
            _ => None,
        }
    }
}

/// What the ear needs and does not have. Every variant carries what the footer
/// prints after it, so the person reads the file or the device, not "error".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EarError {
    /// The `speech` binary is not where the configuration says it is.
    MissingBinary { path: String },
    /// The model file is not there.
    MissingModel { path: String },
    /// There is no GPU and the local ear was asked for one: no falling back to
    /// the CPU behind the person's back, which takes seconds per phrase.
    NoGpu,
    /// speech.cpp did not come up, or refused a request. The text is its own.
    Refused { message: String },
    /// The worker process died in the middle.
    Died { message: String },
    /// It answered something the protocol does not have.
    Protocol { message: String },
    /// It did not answer in time.
    Timeout { secs: u64 },
    /// The request was cancelled.
    Cancelled,
    /// This build has no microphone (the `mic` feature is off).
    NoCapture,
}

impl fmt::Display for EarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingBinary { path } => write!(f, "missing speech binary: {path}"),
            Self::MissingModel { path } => write!(f, "missing model: {path}"),
            Self::NoGpu => write!(f, "speech.cpp sees no GPU"),
            Self::Refused { message } => write!(f, "speech.cpp refused: {message}"),
            Self::Died { message } => write!(f, "speech.cpp stopped: {message}"),
            Self::Protocol { message } => write!(f, "speech.cpp said something unexpected: {message}"),
            Self::Timeout { secs } => write!(f, "no answer in {secs} s"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::NoCapture => write!(f, "this build cannot capture audio"),
        }
    }
}

impl std::error::Error for EarError {}

/// The one interface the TUI has with whoever transcribes (see the module doc:
/// the API ear and the server ear of lot 137 land behind this trait).
///
/// Implementations are cheap to call more than once and are shared by the TUI
/// (`Arc<dyn Ear>`), so the process a local ear starts survives between two
/// dictations, which is exactly what makes the second one fast.
pub(crate) trait Ear: Send + Sync {
    /// Which ear this is.
    fn name(&self) -> EarName;

    /// Whether it can work here, right now. Reads the disk (and, for the local
    /// ear, asks speech.cpp for its devices); starts nothing and keeps nothing
    /// running, so the TUI can ask before opening the microphone.
    fn ready(&self) -> Result<(), EarError>;

    /// Starts whatever has to be started (a process, a socket) and warms it up.
    /// Called before the microphone opens, so the first phrase does not wait for
    /// a model to load. Idempotent: a second call with the process already alive
    /// does nothing.
    fn open(&self) -> Result<(), EarError>;

    /// Transcribes one phrase of 16 kHz mono PCM.
    ///
    /// `partial` is called with the text so far, zero or more times, by an ear
    /// that streams (the socket one of lot 137). The phrase-based ears below
    /// never call it, and the TUI shows it in the footer while the phrase is in
    /// flight. The return value is the whole phrase.
    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut dyn FnMut(&str),
    ) -> Result<String, EarError>;

    /// Stops what [`Ear::open`] started. Called when the dictation ends and,
    /// after the idle window, by the TUI.
    fn close(&self);
}

/// Why a dictation ended. The footer says it, and the two first ones are the
/// difference between "I stopped it" and "it broke".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    /// The person stopped it: Esc, the key again, `/dictation`.
    Stopped,
    /// No microphone, or the device went away in the middle.
    NoMicrophone,
    /// The ear could not start, or failed while it ran. The error says what to
    /// install, and the footer translates it.
    Ear(EarError),
    /// The 60 s without a word limit.
    Silence,
    /// The ten minute limit.
    TooLong,
    /// The source ran out of audio: a WAV in the tests, or a device that closed
    /// cleanly.
    SourceEnded,
}

/// What the dictation thread tells the TUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DictationEvent {
    /// Opening the ear (a process, a socket) and the microphone.
    Preparing,
    /// The microphone is open and the detector is listening.
    Listening,
    /// How loud the microphone is, 0..=100, at most ten times a second.
    Level(u8),
    /// A phrase closed and its text is on its way.
    Transcribing,
    /// Text. `partial` is true for a streaming ear's text so far (replaces the
    /// previous partial) and false for a whole phrase, which is what enters the
    /// composer.
    Text { text: String, partial: bool },
    /// The dictation is over, and why.
    Finished(StopReason),
}
