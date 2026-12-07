//! Audio and ears for the tests: a WAV on disk, a fake microphone, a fake ear.
//!
//! The rule of the lot is that no test touches a real microphone and no test
//! carries a recording of anybody: the WAV a test reads is one the test itself
//! wrote — a tone, silence and their lengths — and the ear answers from a script.
//! What the tests check is the plumbing the person depends on: the phrases, the
//! order of the events, the reasons, and that the ear opens once.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::microphone::{AudioSource, Reading};
use super::vad::{RATE, FRAME};
use super::{Ear, EarError, EarName};

/// Ten milliseconds of nothing.
pub(crate) fn silence(ms: u32) -> Vec<i16> {
    vec![0; samples_of(ms)]
}

/// A sine at 220 Hz, `amplitude` of full scale, which the detector hears as a
/// voice.
pub(crate) fn tone(ms: u32, amplitude: f32) -> Vec<i16> {
    (0..samples_of(ms))
        .map(|index| {
            let phase = std::f32::consts::TAU * 220.0 * index as f32 / RATE as f32;
            (phase.sin() * amplitude * f32::from(i16::MAX)) as i16
        })
        .collect()
}

fn samples_of(ms: u32) -> usize {
    (RATE as usize * ms as usize) / 1000
}

/// Writes 16 kHz mono 16-bit PCM as a RIFF/WAVE file: the smallest thing a
/// person would call a WAV, without a dependency for it.
pub(crate) fn write_wav_pcm16(path: &Path, samples: &[i16]) {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // one channel
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes()); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    std::fs::write(path, out).expect("a WAV on disk");
}

/// Reads a 16 kHz mono 16-bit PCM WAV and hands it over ten milliseconds at a
/// time, which is what a microphone would do.
pub(crate) struct WavSource {
    samples: Vec<i16>,
    position: usize,
}

impl WavSource {
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err("not a RIFF/WAVE file".to_string());
        }
        let mut position = 12;
        let mut channels = 0u16;
        let mut rate = 0u32;
        let mut bits = 0u16;
        let mut data: Option<&[u8]> = None;
        while position + 8 <= bytes.len() {
            let id = &bytes[position..position + 4];
            let size = u32::from_le_bytes([
                bytes[position + 4],
                bytes[position + 5],
                bytes[position + 6],
                bytes[position + 7],
            ]) as usize;
            let body = position + 8;
            let end = (body + size).min(bytes.len());
            if id == b"fmt " && size >= 16 {
                channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
                rate = u32::from_le_bytes([
                    bytes[body + 4],
                    bytes[body + 5],
                    bytes[body + 6],
                    bytes[body + 7],
                ]);
                bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            } else if id == b"data" {
                data = Some(&bytes[body..end]);
            }
            position = body + size + (size % 2);
        }
        if channels != 1 || rate != RATE || bits != 16 {
            return Err(format!(
                "the tests' WAVs are {RATE} Hz mono 16-bit, this one is {rate} Hz {channels} channels {bits}-bit"
            ));
        }
        let data = data.ok_or_else(|| "no data chunk".to_string())?;
        let samples = data
            .chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        Ok(Self {
            samples,
            position: 0,
        })
    }
}

impl AudioSource for WavSource {
    fn read(&mut self) -> Reading {
        if self.position >= self.samples.len() {
            return Reading::End;
        }
        let end = (self.position + FRAME).min(self.samples.len());
        let chunk = self.samples[self.position..end].to_vec();
        self.position = end;
        Reading::Samples(chunk)
    }
}

/// A device that is not there.
pub(crate) struct BrokenSource;

impl AudioSource for BrokenSource {
    fn read(&mut self) -> Reading {
        Reading::Failed
    }
}

/// A microphone that hears nothing, for the tests that wait for a limit.
pub(crate) struct EndlessSilence;

impl AudioSource for EndlessSilence {
    fn read(&mut self) -> Reading {
        std::thread::sleep(Duration::from_millis(5));
        Reading::Samples(vec![0; FRAME])
    }
}

/// A microphone in a room where somebody talks without stopping.
pub(crate) struct EndlessVoice;

impl AudioSource for EndlessVoice {
    fn read(&mut self) -> Reading {
        std::thread::sleep(Duration::from_millis(5));
        Reading::Samples(tone(10, 0.3))
    }
}

/// An ear that answers from a script.
pub(crate) struct FakeEar {
    answers: Mutex<VecDeque<String>>,
    /// What it says while the phrase is in flight, if it streams.
    partial: Option<String>,
    /// The error `transcribe` gives instead of a text.
    failure: Mutex<Option<EarError>>,
    /// The error `open` gives.
    fail_open: Mutex<Option<EarError>>,
    opened: AtomicUsize,
    transcribed: AtomicUsize,
    closed: AtomicUsize,
}

impl FakeEar {
    pub(crate) fn with_texts(texts: &[&str]) -> Self {
        Self {
            answers: Mutex::new(texts.iter().map(|text| text.to_string()).collect()),
            partial: None,
            failure: Mutex::new(None),
            fail_open: Mutex::new(None),
            opened: AtomicUsize::new(0),
            transcribed: AtomicUsize::new(0),
            closed: AtomicUsize::new(0),
        }
    }

    /// One that reports a partial before the whole phrase, as an API ear would.
    pub(crate) fn streaming(partial: &str, text: &str) -> Self {
        let mut ear = Self::with_texts(&[text]);
        ear.partial = Some(partial.to_string());
        ear
    }

    /// One that cannot start.
    pub(crate) fn failing(error: EarError) -> Self {
        let ear = Self::with_texts(&[]);
        *ear.fail_open.lock().unwrap() = Some(error);
        ear
    }

    pub(crate) fn opened(&self) -> usize {
        self.opened.load(Ordering::Relaxed)
    }

    pub(crate) fn transcribed(&self) -> usize {
        self.transcribed.load(Ordering::Relaxed)
    }

    pub(crate) fn closed(&self) -> usize {
        self.closed.load(Ordering::Relaxed)
    }
}

impl Ear for FakeEar {
    fn name(&self) -> EarName {
        EarName::Local
    }

    fn ready(&self) -> Result<(), EarError> {
        match self.fail_open.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn open(&self) -> Result<(), EarError> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        self.ready()
    }

    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, EarError> {
        self.transcribed.fetch_add(1, Ordering::Relaxed);
        assert!(!pcm.is_empty(), "an empty phrase never reaches an ear");
        if let Some(error) = self.failure.lock().unwrap().clone() {
            return Err(error);
        }
        if let Some(text) = &self.partial {
            partial(text);
        }
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| EarError::Refused {
                message: "the script ran out".to_string(),
            })
    }

    fn close(&self) {
        self.closed.fetch_add(1, Ordering::Relaxed);
    }
}

/// The WAV the tests read is the WAV the tests write: the reader and the writer
/// agree on the format the microphone and the ear both speak.
#[test]
fn the_writer_and_the_reader_agree() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("uno.wav");
    write_wav_pcm16(&path, &tone(20, 0.5));
    let mut source = WavSource::open(&path).expect("the WAV the writer wrote");
    let mut total = 0;
    loop {
        match source.read() {
            Reading::Samples(samples) => total += samples.len(),
            Reading::End => break,
            Reading::Failed => panic!("a WAV does not fail"),
        }
    }
    assert_eq!(total, samples_of(20));
}
