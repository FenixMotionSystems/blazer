//! Turning an attached audio file into a container the provider takes.
//!
//! A phone records `.m4a` (AAC in MP4) and WhatsApp sends `.ogg` (Opus); a
//! person may also attach `.flac`, `.aac`, `.webm` or `.mp3`. An OpenAI-style
//! `input_audio` part names its container, and most endpoints only take `wav`
//! or `mp3` — so a perfectly good m4a bounces. This module is the one place
//! that looks at what the destination says it takes and, when the file is not
//! one of those, decodes it with Symphonia (pure Rust: no ffmpeg, no C
//! library, same behaviour on Windows) and hands back a 16-bit mono 16 kHz WAV,
//! which is small and every speech model reads.
//!
//! Where it runs, and where it must not: the conversion belongs to the request
//! that is about to leave for the provider, not to the upload. The original is
//! stored as it arrived (a person can download what they sent), and every
//! surface that builds the request — the web chat in `blazer-server`, the TUI
//! in direct mode, and any client that embeds this engine or reaches it
//! through the relay — inherits the conversion because it happens inside
//! `crate::llm`'s `input_audio` part, below all of them.
//!
//! Opus needs one crate of its own: Symphonia has no decoder for it, and a C
//! `libopus` would have to be built into every Windows binary we ship.
//! [`symphonia_opus`] is the pure-Rust decoder (RFC 6716) for that, registered
//! below at the fallback tier so a future first-party Symphonia release takes
//! over without a code change.

use std::fmt;
use std::io::{Cursor, Read, Seek, SeekFrom};

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia_opus::OpusDecoder;

/// The rate everything is converted to: what speech models are trained on and
/// what [`crate::voice`] already uses for the other direction.
pub const OUT_RATE: u32 = 16_000;

/// The biggest file we will look at — 25 MB, the per-file limit OpenAI
/// documents for audio uploads. Above it the provider refuses the request
/// anyway; refusing here gives a clear sentence instead of an HTTP 413.
pub const MAX_INPUT_BYTES: usize = 25 * 1024 * 1024;

/// The longest audio we will convert: 10 minutes.
///
/// Decoding is what can turn a small m4a into an enormous WAV — a minute of
/// 16 kHz PCM is ~1.9 MB, so ten is ~19 MB, still under the 25 MB the request
/// limit allows. A longer note is not something a provider takes anyway, and
/// the cap is checked while decoding so an hour-long file is not buffered
/// first.
pub const MAX_SECONDS: f64 = 10.0 * 60.0;

/// One of the containers an `input_audio` part can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioFormat {
    Wav,
    Mp3,
}

impl AudioFormat {
    /// The word the provider's `format` field wants.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
        }
    }

    /// The MIME type that goes with [`Self::as_str`].
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Wav => "audio/wav",
            Self::Mp3 => "audio/mpeg",
        }
    }
}

/// What a destination that declares nothing gets: the two formats OpenAI's own
/// audio input documents, and the two every OpenAI-compatible endpoint we have
/// measured accepts.
pub const DEFAULT_ACCEPTED: &[AudioFormat] = &[AudioFormat::Wav, AudioFormat::Mp3];

/// Audio ready to become an `input_audio` part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedAudio {
    /// What travels, base64'd by the caller.
    pub bytes: Vec<u8>,
    /// The container's MIME type, which is also the `data:` URI type some
    /// endpoints want.
    pub mime_type: &'static str,
    /// What the `format` field says.
    pub format: AudioFormat,
}

/// The two ceilings, as a value so a test can tighten them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub max_bytes: usize,
    pub max_seconds: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_INPUT_BYTES,
            max_seconds: MAX_SECONDS,
        }
    }
}

/// Why an attachment did not become an `input_audio` part.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioConvertError {
    /// Bigger than [`Limits::max_bytes`], before anything is decoded.
    TooLarge { bytes: usize, limit: usize },
    /// Longer than [`Limits::max_seconds`], found while decoding.
    TooLong { seconds: f64, limit: f64 },
    /// Not a container or codec this module reads.
    Unsupported(String),
    /// A container we know, that would not decode.
    Decode(String),
    /// The destination declares formats we cannot produce from this file.
    NotAccepted { source: String },
}

impl fmt::Display for AudioConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { bytes, limit } => {
                write!(
                    f,
                    "the file is {} and the limit is {}",
                    size(*bytes),
                    size(*limit)
                )
            }
            Self::TooLong { seconds, limit } => {
                write!(f, "it is {seconds:.1} s long and the limit is {limit:.1} s")
            }
            Self::Unsupported(what) => write!(f, "{what}"),
            Self::Decode(what) => write!(f, "it would not decode: {what}"),
            Self::NotAccepted { source } => write!(
                f,
                "the destination takes no format a {source} can become (only wav can be produced)"
            ),
        }
    }
}

impl std::error::Error for AudioConvertError {}

/// A size the way a person reads it: kB below a megabyte, MB above.
fn size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} kB", bytes as f64 / 1024.0)
    }
}

/// [`for_provider`] with the default ceilings.
pub fn for_provider(
    bytes: &[u8],
    mime: &str,
    accepted: &[AudioFormat],
) -> Result<PreparedAudio, AudioConvertError> {
    for_provider_with(bytes, mime, accepted, Limits::default())
}

/// The bytes of an `input_audio` payload for a destination that takes
/// `accepted`, converting only when the file is not already one of those.
///
/// `mime` is what the attachment says it is (see
/// [`crate::llm::ImageAttachment::from_path`]); the content is sniffed too, so
/// a `.m4a` someone renamed still decodes and a real WAV is never re-encoded.
pub fn for_provider_with(
    bytes: &[u8],
    mime: &str,
    accepted: &[AudioFormat],
    limits: Limits,
) -> Result<PreparedAudio, AudioConvertError> {
    if bytes.len() > limits.max_bytes {
        return Err(AudioConvertError::TooLarge {
            bytes: bytes.len(),
            limit: limits.max_bytes,
        });
    }
    let source = Source::of(mime, bytes);
    if source == Source::Unknown {
        return Err(AudioConvertError::Unsupported(format!(
            "the audio type '{mime}' is not one this can read (wav, mp3, m4a/aac, flac, \
             ogg/vorbis, ogg/opus, webm)"
        )));
    }
    // What the destination takes and what the file already is: hand it over
    // untouched. Re-encoding an mp3 would cost quality for nothing.
    if let Some(format) = source.as_format() {
        if accepted.contains(&format) {
            return Ok(PreparedAudio {
                bytes: bytes.to_vec(),
                mime_type: format.mime_type(),
                format,
            });
        }
    }
    if !accepted.contains(&AudioFormat::Wav) {
        return Err(AudioConvertError::NotAccepted {
            source: source.name().to_string(),
        });
    }
    let (samples, rate) = decode_mono(bytes, source, limits)?;
    let samples = resample(&samples, rate, OUT_RATE);
    let pcm: Vec<i16> = samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect();
    Ok(PreparedAudio {
        bytes: crate::voice::wav::encode(&pcm),
        mime_type: AudioFormat::Wav.mime_type(),
        format: AudioFormat::Wav,
    })
}

/// What container the bytes are in, as far as this module cares.
///
/// The magic wins over the MIME type because a phone or a messenger gets the
/// extension wrong more often than it gets the bytes wrong; the MIME type is
/// what decides between the streams that share a header (mp3 and AAC both
/// start with `0xFF 0xFx`, so that sync word is never sniffed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Wav,
    Mp3,
    /// AAC in its own ADTS framing (`.aac`), not in MP4.
    Adts,
    /// AAC in MP4 (`.m4a`, what a phone records).
    Mp4,
    Flac,
    /// Ogg: Vorbis or Opus, whoever the stream says.
    Ogg,
    /// Matroska/WebM.
    Webm,
    Unknown,
}

impl Source {
    fn of(mime: &str, bytes: &[u8]) -> Self {
        let sniffed = Self::sniff(bytes);
        if sniffed != Self::Unknown {
            return sniffed;
        }
        let mime = mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        match mime.as_str() {
            "audio/wav" | "audio/x-wav" | "audio/wave" | "audio/vnd.wave" => Self::Wav,
            "audio/mpeg" | "audio/mp3" | "audio/mpeg3" | "audio/x-mp3" => Self::Mp3,
            "audio/aac" | "audio/x-aac" | "audio/aacp" => Self::Adts,
            "audio/mp4" | "audio/x-m4a" | "audio/m4a" => Self::Mp4,
            "audio/flac" | "audio/x-flac" => Self::Flac,
            "audio/ogg" | "audio/opus" | "audio/vorbis" | "application/ogg" => Self::Ogg,
            "audio/webm" | "video/webm" | "audio/x-matroska" | "video/x-matroska" => Self::Webm,
            _ => {
                if bytes.starts_with(b"ID3") {
                    Self::Mp3
                } else {
                    Self::Unknown
                }
            }
        }
    }

    fn sniff(bytes: &[u8]) -> Self {
        if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
            Self::Wav
        } else if bytes.starts_with(b"fLaC") {
            Self::Flac
        } else if bytes.starts_with(b"OggS") {
            Self::Ogg
        } else if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
            Self::Webm
        } else if bytes.get(4..8) == Some(b"ftyp") {
            Self::Mp4
        } else {
            Self::Unknown
        }
    }

    /// The container when the destination would take it as it is, and what to
    /// call it then.
    fn as_format(self) -> Option<AudioFormat> {
        match self {
            Self::Wav => Some(AudioFormat::Wav),
            Self::Mp3 => Some(AudioFormat::Mp3),
            _ => None,
        }
    }

    /// The word an error uses for what came in.
    fn name(self) -> &'static str {
        match self {
            Self::Wav => "wav",
            Self::Mp3 => "mp3",
            Self::Adts => "aac",
            Self::Mp4 => "m4a",
            Self::Flac => "flac",
            Self::Ogg => "ogg",
            Self::Webm => "webm",
            Self::Unknown => "file",
        }
    }

    /// What the probe is hinted with. Symphonia scores by content anyway; the
    /// hint only breaks ties.
    fn extension(self) -> Option<&'static str> {
        match self {
            Self::Wav => Some("wav"),
            Self::Mp3 => Some("mp3"),
            Self::Adts => Some("aac"),
            Self::Mp4 => Some("m4a"),
            Self::Flac => Some("flac"),
            Self::Ogg => Some("ogg"),
            Self::Webm => Some("webm"),
            Self::Unknown => None,
        }
    }
}

/// The bytes of any container this build reads, as one mono track of `f32`.
///
/// The rate comes back with the samples because it is whatever the file says:
/// 48 kHz from an iPhone, 44.1 from an Android recording, 8 from an old note.
fn decode_mono(
    bytes: &[u8],
    source: Source,
    limits: Limits,
) -> Result<(Vec<f32>, u32), AudioConvertError> {
    let unreadable = |error: SymphoniaError| match error {
        SymphoniaError::Unsupported(_) => AudioConvertError::Unsupported(format!(
            "the {} could not be read: {error}",
            source.name()
        )),
        other => AudioConvertError::Decode(format!("{other}")),
    };
    debug_assert!(
        source != Source::Unknown,
        "the public API refuses an unknown type before it gets here"
    );
    let stream = MediaSourceStream::new(Box::new(BytesSource::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = source.extension() {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(unreadable)?;
    let (track_id, params) = {
        let track = format.default_track(TrackType::Audio).ok_or_else(|| {
            AudioConvertError::Unsupported(format!(
                "the {} file has no audio track in it",
                source.name()
            ))
        })?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .cloned()
            .ok_or_else(|| {
                AudioConvertError::Unsupported(format!(
                    "the {} file does not say which codec it holds",
                    source.name()
                ))
            })?;
        (track.id, params)
    };
    let mut decoder = codec_registry()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|error| {
            AudioConvertError::Unsupported(format!(
                "the {} track uses a codec this build cannot decode ({error})",
                source.name()
            ))
        })?;

    let mut mono: Vec<f32> = Vec::new();
    let mut rate = 0u32;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A chained Ogg stream is a different recording after the first
            // one; a voice note never is, so the first chain is the note.
            Err(SymphoniaError::ResetRequired) => break,
            Err(error) => return Err(AudioConvertError::Decode(format!("{error}"))),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // One frame the codec cannot read must not lose the whole note:
            // skip it, the way Symphonia's own example does.
            Err(SymphoniaError::DecodeError(_)) | Err(SymphoniaError::IoError(_)) => continue,
            Err(error) => return Err(AudioConvertError::Decode(format!("{error}"))),
        };
        let channels = decoded.spec().channels().count().max(1);
        rate = decoded.spec().rate();
        let mut interleaved: Vec<f32> = Vec::new();
        decoded.copy_to_vec_interleaved(&mut interleaved);
        mono.extend(
            interleaved
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        );
        if rate > 0 {
            let seconds = mono.len() as f64 / f64::from(rate);
            if seconds > limits.max_seconds {
                return Err(AudioConvertError::TooLong {
                    seconds,
                    limit: limits.max_seconds,
                });
            }
        }
    }
    if rate == 0 {
        return Err(AudioConvertError::Decode(
            "the file does not say its sample rate".to_string(),
        ));
    }
    if mono.is_empty() {
        return Err(AudioConvertError::Decode(
            "the file holds no audio".to_string(),
        ));
    }
    Ok((mono, rate))
}

/// Symphonia's own codecs plus Opus, built once.
///
/// Opus is registered at [`Tier::Fallback`] so the day Symphonia ships its own
/// decoder (the crate this one packages is the upstream PR), that one wins and
/// this depends on nothing but Symphonia.
fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: std::sync::OnceLock<CodecRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        registry
    })
}

/// Bytes already in memory, as a media source (Symphonia wants `Read + Seek`).
struct BytesSource {
    cursor: Cursor<Vec<u8>>,
}

impl BytesSource {
    fn new(bytes: &[u8]) -> Self {
        Self {
            cursor: Cursor::new(bytes.to_vec()),
        }
    }
}

impl Read for BytesSource {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.cursor.read(buffer)
    }
}

impl Seek for BytesSource {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.cursor.seek(position)
    }
}

impl MediaSource for BytesSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.cursor.get_ref().len() as u64)
    }
}

/// Resample mono audio from `from` to `to` Hz.
///
/// A Blackman-windowed sinc, evaluated at each output position: a table of
/// `up` phases (one per fractional position, from the two rates' gcd), each
/// with `2 * half + 1` weights. Linear interpolation would be shorter and
/// would alias a 48 kHz recording down to 16 kHz badly enough to be heard as
/// lisping; `rubato` would be a whole crate and an API for the one thing
/// speech needs — no dependency, ~40 lines, and its own test proves a tone
/// comes out at the same pitch.
///
/// The cutoff sits at 95% of the lower Nyquist, never above 7 kHz (speech has
/// nothing up there worth keeping and the margin keeps the window's own ripple
/// away from the band edge), with a ~2 kHz transition, which lands at 49 taps
/// per output sample at 48 kHz.
pub(crate) fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == to {
        return input.to_vec();
    }
    let divisor = gcd(from, to);
    let up = (to / divisor) as usize;
    let down = u64::from(from / divisor);

    let cutoff_hz = (0.95 * f64::from(from.min(to)) / 2.0).min(7_000.0);
    let cutoff = cutoff_hz / f64::from(from);
    let half = (f64::from(from) / 2_000.0) as usize;
    let half = half.clamp(8, 64);
    let span = half as f64 + 1.0;
    let taps = 2 * half + 1;
    let mut weights = vec![0.0f32; up * taps];
    for phase in 0..up {
        let fraction = phase as f64 / up as f64;
        for tap in 0..taps {
            let x = fraction + half as f64 - tap as f64;
            let sinc = if x == 0.0 {
                1.0
            } else {
                let u = std::f64::consts::PI * 2.0 * cutoff * x;
                u.sin() / u
            };
            let window = if x.abs() <= span {
                let a = std::f64::consts::PI * x / span;
                0.42 + 0.5 * a.cos() + 0.08 * (2.0 * a).cos()
            } else {
                0.0
            };
            weights[phase * taps + tap] = (2.0 * cutoff * sinc * window) as f32;
        }
    }

    let out_len = (input.len() as f64 * f64::from(to) / f64::from(from)).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let position = index as u64 * down;
        let base = (position / up as u64) as isize;
        let phase = (position % up as u64) as usize;
        let kernel = &weights[phase * taps..(phase + 1) * taps];
        let mut sum = 0.0f64;
        let mut weight_sum = 0.0f64;
        for (tap, weight) in kernel.iter().enumerate() {
            let sample = base + tap as isize - half as isize;
            if sample < 0 || sample as usize >= input.len() {
                continue;
            }
            sum += f64::from(input[sample as usize]) * f64::from(*weight);
            weight_sum += f64::from(*weight);
        }
        // Normalising by the weights that actually landed keeps the edges and
        // the DC gain honest without a special case for either.
        out.push(if weight_sum.abs() > 1e-9 {
            (sum / weight_sum) as f32
        } else {
            0.0
        });
    }
    out
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let rest = a % b;
        a = b;
        b = rest;
    }
    a.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const M4A: &[u8] = include_bytes!("../tests/fixtures/audio/voz.m4a");
    const OPUS: &[u8] = include_bytes!("../tests/fixtures/audio/voz.opus");
    const OGG: &[u8] = include_bytes!("../tests/fixtures/audio/voz.ogg");
    const FLAC: &[u8] = include_bytes!("../tests/fixtures/audio/tono.flac");
    const AAC: &[u8] = include_bytes!("../tests/fixtures/audio/voz.aac");
    const WEBM: &[u8] = include_bytes!("../tests/fixtures/audio/voz.webm");
    const MP3: &[u8] = include_bytes!("../tests/fixtures/audio/tono.mp3");

    /// The parts of a WAV header our output must have, read without a library.
    #[derive(Debug, PartialEq)]
    struct Wav {
        rate: u32,
        channels: u16,
        bits: u16,
        frames: usize,
    }

    impl Wav {
        fn seconds(&self) -> f64 {
            self.frames as f64 / f64::from(self.rate)
        }
    }

    fn parse_wav(bytes: &[u8]) -> Wav {
        assert!(bytes.len() > 44, "too short to be a WAV");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let mut wav = Wav {
            rate: 0,
            channels: 0,
            bits: 0,
            frames: 0,
        };
        let mut pos = 12;
        while pos + 8 <= bytes.len() {
            let id = &bytes[pos..pos + 4];
            let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            let end = (pos + 8 + len).min(bytes.len());
            let body = &bytes[pos + 8..end];
            match id {
                b"fmt " => {
                    wav.channels = u16::from_le_bytes(body[2..4].try_into().unwrap());
                    wav.rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
                    wav.bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
                }
                b"data" => {
                    let frame_bytes = usize::from(wav.channels) * usize::from(wav.bits) / 8;
                    wav.frames = body.len() / frame_bytes;
                }
                _ => {}
            }
            pos += 8 + len + (len & 1);
        }
        wav
    }

    fn converted(bytes: &[u8], mime: &str) -> PreparedAudio {
        for_provider(bytes, mime, DEFAULT_ACCEPTED).expect("has to convert")
    }

    #[test]
    fn an_m4a_from_a_phone_comes_out_as_wav_16k_mono() {
        let prepared = converted(M4A, "audio/mp4");
        assert_eq!(prepared.format, AudioFormat::Wav);
        assert_eq!(prepared.mime_type, "audio/wav");
        let wav = parse_wav(&prepared.bytes);
        assert_eq!(
            (wav.rate, wav.channels, wav.bits),
            (OUT_RATE, 1, 16),
            "16 bits, one channel, {OUT_RATE} Hz — and the fixture is 48 kHz stereo"
        );
        // The fixture is 1.2 s of tone; AAC priming may add a few ms.
        assert!(
            (wav.seconds() - 1.2).abs() < 0.1,
            "{} s, expected 1.2",
            wav.seconds()
        );
    }

    #[test]
    fn the_opus_a_phone_sends_comes_out_as_wav_too() {
        let prepared = converted(OPUS, "audio/ogg");
        assert_eq!(prepared.format, AudioFormat::Wav);
        let wav = parse_wav(&prepared.bytes);
        assert_eq!((wav.rate, wav.channels, wav.bits), (OUT_RATE, 1, 16));
        assert!(
            (wav.seconds() - 1.2).abs() < 0.1,
            "{} s, expected 1.2",
            wav.seconds()
        );
    }

    #[test]
    fn the_other_containers_symphonia_reads_convert_as_well() {
        // The `.aac` fixture says 0.64 s and not the 0.4 s of tone it was cut
        // from: ADTS has no gapless metadata, so the encoder's last frame is
        // padding a decoder cannot know to drop (ffprobe says 0.64 s too).
        for (bytes, mime, seconds) in [
            (OGG, "audio/ogg", 0.4),
            (FLAC, "audio/flac", 0.4),
            (AAC, "audio/aac", 0.64),
            (WEBM, "audio/webm", 1.2),
        ] {
            let prepared = converted(bytes, mime);
            let wav = parse_wav(&prepared.bytes);
            assert_eq!(
                (wav.rate, wav.channels, wav.bits),
                (OUT_RATE, 1, 16),
                "{mime}"
            );
            assert!(
                (wav.seconds() - seconds).abs() < 0.15,
                "{mime}: {} s, expected {seconds}",
                wav.seconds()
            );
        }
    }

    #[test]
    fn wav_and_mp3_pass_through_untouched() {
        let wav = crate::voice::wav::encode_with(&[0i16; 1600], 16_000);
        let prepared = converted(&wav, "audio/wav");
        assert_eq!(prepared.format, AudioFormat::Wav);
        assert_eq!(prepared.bytes, wav, "a WAV is already what we would make");

        let prepared = converted(MP3, "audio/mpeg");
        assert_eq!(prepared.format, AudioFormat::Mp3);
        assert_eq!(prepared.bytes, MP3, "mp3 is accepted and is not re-encoded");
        assert_eq!(prepared.mime_type, "audio/mpeg");
    }

    #[test]
    fn a_destination_that_takes_only_mp3_gets_a_clear_refusal() {
        // We can produce WAV or pass mp3 through; an m4a cannot become mp3
        // without an encoder, so saying so beats sending something refused.
        let error = for_provider(M4A, "audio/mp4", &[AudioFormat::Mp3]).unwrap_err();
        assert!(
            matches!(error, AudioConvertError::NotAccepted { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("wav"), "{error}");
    }

    #[test]
    fn what_nobody_can_read_says_what_it_was() {
        let error = for_provider(b"no soy audio", "audio/x-ms-wma", DEFAULT_ACCEPTED).unwrap_err();
        assert!(
            matches!(error, AudioConvertError::Unsupported(_)),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(text.contains("audio/x-ms-wma"), "says what came in: {text}");
        assert!(text.contains("wav"), "the formats we do read: {text}");
    }

    #[test]
    fn a_file_over_the_size_cap_is_refused_before_decoding() {
        let limits = Limits {
            max_bytes: 1024,
            ..Limits::default()
        };
        let error = for_provider_with(M4A, "audio/mp4", DEFAULT_ACCEPTED, limits).unwrap_err();
        assert!(
            matches!(error, AudioConvertError::TooLarge { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("5.4 kB"), "{error}");
        assert!(error.to_string().contains("1.0 kB"), "{error}");
    }

    #[test]
    fn a_recording_longer_than_the_cap_stops_with_a_clear_error() {
        let limits = Limits {
            max_seconds: 0.5,
            ..Limits::default()
        };
        let error = for_provider_with(M4A, "audio/mp4", DEFAULT_ACCEPTED, limits).unwrap_err();
        assert!(
            matches!(error, AudioConvertError::TooLong { .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("0.5 s"), "{error}");
    }

    #[test]
    fn the_default_is_wav_and_mp3() {
        assert_eq!(
            DEFAULT_ACCEPTED,
            &[AudioFormat::Wav, AudioFormat::Mp3],
            "a destination that declares nothing gets the two OpenAI documents"
        );
    }

    #[test]
    fn the_resampler_keeps_the_pitch() {
        let input: Vec<f32> = (0..48_000)
            .map(|i| (2.0 * std::f32::consts::PI * 1_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let out = resample(&input, 48_000, 16_000);
        assert_eq!(out.len(), 16_000, "one second in, one second out");
        let crossings = out
            .windows(2)
            .filter(|pair| (pair[0] <= 0.0) != (pair[1] <= 0.0))
            .count();
        assert!(
            (crossings as i64 - 2_000).abs() <= 8,
            "1 kHz keeps 2 zero crossings per cycle, saw {crossings}"
        );
        let peak = out
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        assert!((peak - 1.0).abs() < 0.1, "amplitude came out at {peak}");
    }

    #[test]
    fn the_resampler_upsamples_as_well() {
        // 8 kHz in, 16 kHz out: the tone doubles its samples, not its pitch.
        let input: Vec<f32> = (0..8_000)
            .map(|i| (2.0 * std::f32::consts::PI * 500.0 * i as f32 / 8_000.0).sin())
            .collect();
        let out = resample(&input, 8_000, 16_000);
        assert_eq!(out.len(), 16_000);
        let crossings = out
            .windows(2)
            .filter(|pair| (pair[0] <= 0.0) != (pair[1] <= 0.0))
            .count();
        assert!(
            (crossings as i64 - 1_000).abs() <= 8,
            "500 Hz keeps 500 cycles a second, saw {crossings} crossings"
        );
    }
}
