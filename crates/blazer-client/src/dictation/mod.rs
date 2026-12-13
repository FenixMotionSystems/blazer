//! Dictation: speak, and the text lands in the composer.
//!
//! Three pieces, and only the first one knows how the text is made:
//!
//! - [`Ear`] turns one closed phrase of audio into text. Three do it, and the
//!   TUI does not know which: [`local_ear::LocalEar`] (Parakeet TDT 0.6B v3
//!   through speech.cpp, one `speech worker` process alive for the whole
//!   session), [`api_ear::ApiEar`] (Voxtral realtime or Mini Transcribe, with
//!   the key of this machine) and [`server_ear::ServerEar`] (the server's ear,
//!   decision b: the audio goes there and it transcribes it with its Parakeet
//!   or its key).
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

pub(crate) mod api_ear;
pub(crate) mod config;
pub(crate) mod local_ear;
pub(crate) mod microphone;
pub(crate) mod recorder;
pub(crate) mod server_ear;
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

    /// What `[dictation] ear` and `BLAZER_DICTATION_EAR` take. Generous: `local`,
    /// `parakeet`, `api`, `mistral` and `server` all mean something a person can
    /// type, and a typo must not silently choose another ear.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "local" | "parakeet" => Some(Self::Local),
            "api" | "mistral" | "voxtral" => Some(Self::Api),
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
    /// This build has no microphone (the `mic` feature is off). A build with
    /// the feature cannot reach it, which is why it is allowed to go unused
    /// there; the footer reads it in both.
    #[cfg_attr(feature = "mic", allow(dead_code))]
    NoCapture,
    /// The api ear has no key: the footer names the variable to set.
    NoKey { name: String },
    /// The provider refused the key (401/403): it is wrong or expired.
    KeyRejected,
    /// The network did not answer: the audio is safe, and the last ten minutes
    /// are kept for `/dictation retry`.
    Network { message: String },
    /// The provider, or the server, answered with a refusal of its own.
    Api { message: String },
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
            Self::NoKey { name } => write!(f, "no key: set {name}"),
            Self::KeyRejected => write!(f, "the key was refused"),
            Self::Network { message } => write!(f, "the network: {message}"),
            Self::Api { message } => write!(f, "it refused: {message}"),
        }
    }
}

impl std::error::Error for EarError {}

/// The provider's and speech.cpp's errors, said the way the footer says them.
impl From<blazer_common::voice::VoiceError> for EarError {
    fn from(error: blazer_common::voice::VoiceError) -> Self {
        use blazer_common::voice::VoiceError as Voice;
        match error {
            Voice::MissingBinary { path } => Self::MissingBinary { path },
            Voice::MissingModel { path } => Self::MissingModel { path },
            Voice::NoGpu => Self::NoGpu,
            Voice::Refused { message } => Self::Refused { message },
            Voice::Protocol { message } => Self::Protocol { message },
            Voice::Died { message } => Self::Died { message },
            Voice::Timeout { secs } => Self::Timeout { secs },
            Voice::Cancelled => Self::Cancelled,
            Voice::NoKey { name } => Self::NoKey { name },
            Voice::Http { status, .. } if status == 401 || status == 403 => Self::KeyRejected,
            Voice::Http { status, message } => Self::Api {
                message: format!("HTTP {status}: {message}"),
            },
            Voice::Network { message } => Self::Network { message },
            Voice::Unavailable { message } => Self::Api { message },
        }
    }
}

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
        partial: &mut (dyn FnMut(&str) + Send),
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
    /// Another session came to the front, or the frame is no longer the one the
    /// microphone was opened for (lote 185).
    SessionChanged,
    /// The terminal lost the focus: a microphone nobody is typing near is a
    /// microphone left open (lote 185).
    Unfocused,
    /// A screen that covers the conversation opened: the model picker, the
    /// sessions, the provider — anything the person is looking at instead of
    /// the box the words land in (decision of 13-12, tanda A9).
    ModalOpened,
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
