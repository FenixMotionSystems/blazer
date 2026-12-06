//! Where the audio comes from.
//!
//! One trait and two implementations: the microphone of this machine, captured
//! in this process with `cpal` (WASAPI on Windows, ALSA on Linux, CoreAudio on
//! macOS — no `arecord`, no PowerShell), and, in the tests, a WAV file and a fake
//! ([`super::test_support`]).
//!
//! The microphone gives whatever rate and channel count the device has and this
//! module brings it to what the ear wants: **16 kHz, mono, 16-bit**. The
//! resampling is linear interpolation, which is what speech recognition needs.
//!
//! Capture is a feature: `mic` is on by default, and a build with
//! `--no-default-features` has everything but the device, for machines where
//! ALSA's headers are not installed.

// The resampler and the capture thread below need the feature; a build without
// it keeps them compiled for the tests, where they still run.
#![cfg_attr(not(feature = "mic"), allow(dead_code))]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
#[cfg(feature = "mic")]
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::time::Duration;

use super::vad::RATE;

/// What one read of a source gave.
pub(crate) enum Reading {
    /// Mono 16 kHz PCM, as much as the source had ready (often 10 ms).
    Samples(Vec<i16>),
    /// The audio is over: a file ended, or the device closed cleanly.
    End,
    /// The device went away or could not be opened.
    Failed,
}

/// A stream of 16 kHz mono PCM. One implementation per place the audio comes
/// from, and nothing above this trait knows which one it is.
pub(crate) trait AudioSource: Send {
    /// Blocks until there is something to hand over.
    fn read(&mut self) -> Reading;
    /// Stops the capture. Called when the dictation ends, whatever ended it.
    fn close(&mut self) {}
}

/// Brings samples of any rate to 16 kHz, linearly.
pub(crate) struct Resampler {
    source_rate: u32,
    /// Index of the next output sample in the source stream, as a fraction.
    /// Relative to the start of the chunk being pushed.
    position: f64,
    step: f64,
    /// The last sample of the previous chunk: the left side of the first
    /// interpolation of the next one.
    previous: Option<f32>,
}

impl Resampler {
    pub(crate) fn new(source_rate: u32) -> Self {
        Self {
            source_rate,
            position: 0.0,
            step: f64::from(source_rate) / f64::from(RATE),
            previous: None,
        }
    }

    /// Mono 16 kHz samples from however many channels and whatever rate.
    ///
    /// `samples` is interleaved: `channels` values per frame, already normalised
    /// to −1.0..=1.0.
    pub(crate) fn push(&mut self, samples: &[f32], channels: usize) -> Vec<i16> {
        if channels == 0 {
            return Vec::new();
        }
        let frames = samples.len() / channels;
        if frames == 0 {
            return Vec::new();
        }
        // The average of the channels, which is what recording a stereo
        // microphone into one channel means.
        let mut mono = Vec::with_capacity(frames);
        for frame in 0..frames {
            let mut sum = 0.0;
            for channel in 0..channels {
                sum += samples[frame * channels + channel];
            }
            mono.push(sum / channels as f32);
        }
        self.resample(&mono)
    }

    fn resample(&mut self, mono: &[f32]) -> Vec<i16> {
        if self.source_rate == RATE {
            return mono.iter().map(|value| to_pcm(*value)).collect();
        }
        let mut out = Vec::with_capacity((mono.len() as f64 / self.step) as usize + 2);
        // `-1` is the last sample of the previous chunk, when there is one.
        let at = |index: i64| -> Option<f32> {
            match index {
                -1 => self.previous,
                index if index >= 0 => mono.get(index as usize).copied(),
                _ => None,
            }
        };
        loop {
            let left = self.position.floor() as i64;
            let fraction = self.position - left as f64;
            let (Some(a), Some(b)) = (at(left), at(left + 1)) else {
                break;
            };
            let value = f64::from(a) + (f64::from(b) - f64::from(a)) * fraction;
            out.push(to_pcm(value as f32));
            self.position += self.step;
        }
        // Whatever is left of the position belongs to the next chunk, whose
        // sample 0 is this chunk's last: the index is now relative to it.
        self.position -= mono.len() as f64;
        self.previous = mono.last().copied();
        out
    }
}

fn to_pcm(value: f32) -> i16 {
    let clamped = value.clamp(-1.0, 1.0);
    (f64::from(clamped) * f64::from(i16::MAX)).round() as i16
}

/// The microphone of this machine, captured in this process.
pub(crate) struct Microphone {
    receiver: Receiver<Vec<i16>>,
    closed: Arc<AtomicBool>,
    /// The thread that owns the stream: cpal's streams are not `Send` on every
    /// backend, and a stream has to be dropped where it was built.
    owner: Option<std::thread::JoinHandle<()>>,
}

impl Microphone {
    /// Opens the default input device at its own rate and converts to 16 kHz
    /// mono. `device` is the microphone's name (or part of it), or `None` for the
    /// system's default.
    #[cfg(feature = "mic")]
    pub(crate) fn open(device: Option<&str>) -> Result<Self, String> {
        let (sender, receiver) = sync_channel::<Vec<i16>>(64);
        let closed = Arc::new(AtomicBool::new(false));
        let (report, started) = std::sync::mpsc::channel::<Result<(), String>>();

        let wanted = device.map(|name| name.trim().to_string());
        let owner = {
            let closed = Arc::clone(&closed);
            std::thread::Builder::new()
                .name("dictation-microphone".to_string())
                .spawn(move || {
                    let stream = match open_stream(wanted.as_deref(), sender) {
                        Ok(stream) => {
                            let _ = report.send(Ok(()));
                            stream
                        }
                        Err(error) => {
                            let _ = report.send(Err(error));
                            return;
                        }
                    };
                    // The stream lives until the dictation closes the source.
                    while !closed.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    drop(stream);
                })
                .map_err(|error| format!("cannot start the capture thread: {error}"))?
        };

        match started.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Self {
                receiver,
                closed,
                owner: Some(owner),
            }),
            Ok(Err(error)) => {
                let _ = owner.join();
                Err(error)
            }
            Err(_) => Err("the microphone did not answer in 10 s".to_string()),
        }
    }

    /// A build without the `mic` feature: the rest of the dictation works, the
    /// device does not.
    #[cfg(not(feature = "mic"))]
    pub(crate) fn open(_device: Option<&str>) -> Result<Self, String> {
        Err("this build has no microphone support (the `mic` feature is off)".to_string())
    }
}

#[cfg(feature = "mic")]
fn open_stream(
    wanted: Option<&str>,
    sender: SyncSender<Vec<i16>>,
) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let host = cpal::default_host();
    let device = match wanted {
        Some(name) => {
            let devices = host
                .input_devices()
                .map_err(|error| format!("cannot list microphones: {error}"))?;
            let mut found = None;
            for candidate in devices {
                let matches = candidate
                    .description()
                    .map(|description| description.name().contains(name))
                    .unwrap_or(false);
                if matches {
                    found = Some(candidate);
                    break;
                }
            }
            found.ok_or_else(|| format!("no microphone called {name}"))?
        }
        None => host
            .default_input_device()
            .ok_or_else(|| "no default microphone".to_string())?,
    };

    let supported = device
        .default_input_config()
        .map_err(|error| format!("no input configuration: {error}"))?;
    let config = supported.config();
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate();

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build_input::<f32>(&device, &config, channels, rate, sender),
        cpal::SampleFormat::I16 => build_input::<i16>(&device, &config, channels, rate, sender),
        cpal::SampleFormat::U16 => build_input::<u16>(&device, &config, channels, rate, sender),
        cpal::SampleFormat::I32 => build_input::<i32>(&device, &config, channels, rate, sender),
        other => Err(format!("this microphone speaks {other}, which is not handled")),
    }?;
    stream
        .play()
        .map_err(|error| format!("the microphone does not start: {error}"))?;
    Ok(stream)
}

#[cfg(feature = "mic")]
fn build_input<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    rate: u32,
    sender: SyncSender<Vec<i16>>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + Send + 'static,
    f32: cpal::FromSample<T>,
{
    use cpal::traits::DeviceTrait;

    let mut resampler = Resampler::new(rate);
    device
        .build_input_stream::<T, _, _>(
            config.clone(),
            move |data: &[T], _info| {
                let floats: Vec<f32> = data
                    .iter()
                    .map(|sample| cpal::Sample::from_sample(*sample))
                    .collect();
                let pcm = resampler.push(&floats, channels);
                if !pcm.is_empty() {
                    // A full channel means nobody is reading: dropping the audio
                    // is better than blocking the device's thread.
                    let _ = sender.try_send(pcm);
                }
            },
            |_error| {},
            None,
        )
        .map_err(|error| format!("cannot capture: {error}"))
}

impl AudioSource for Microphone {
    fn read(&mut self) -> Reading {
        if self.closed.load(Ordering::Relaxed) {
            return Reading::End;
        }
        match self.receiver.recv_timeout(Duration::from_millis(500)) {
            Ok(samples) => Reading::Samples(samples),
            // A silent second is not the end: the device may just be quiet, and
            // the session's own limits decide when to stop.
            Err(RecvTimeoutError::Timeout) => Reading::Samples(Vec::new()),
            Err(RecvTimeoutError::Disconnected) => Reading::Failed,
        }
    }

    fn close(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        // The owner drops the stream within 50 ms, which is what stops cpal.
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hertz: f32, ms: u32) -> Vec<f32> {
        let samples = (u64::from(rate) * u64::from(ms) / 1000) as usize;
        (0..samples)
            .map(|index| {
                let phase = std::f32::consts::TAU * hertz * index as f32 / rate as f32;
                phase.sin() * 0.5
            })
            .collect()
    }

    /// 48 kHz in, 16 kHz out: a third of the samples, and the tone is still the
    /// tone (counted by zero crossings).
    #[test]
    fn forty_eight_kilohertz_becomes_sixteen_thousand_with_the_tone_kept() {
        let source = sine(48_000, 440.0, 1000);
        let mut resampler = Resampler::new(48_000);
        let out = resampler.push(&source, 1);
        assert!(
            (out.len() as i64 - 16_000).abs() <= 2,
            "one second at 16 kHz, got {}",
            out.len()
        );
        let crossings = out
            .windows(2)
            .filter(|pair| (pair[0] >= 0) != (pair[1] >= 0))
            .count();
        let hertz = crossings as f32 / 2.0;
        assert!(
            (hertz - 440.0).abs() < 20.0,
            "440 Hz through the resampler, got {hertz}"
        );
    }

    /// Two channels become one, averaged.
    #[test]
    fn two_channels_become_the_average() {
        let mut resampler = Resampler::new(RATE);
        let interleaved = vec![0.5f32, -0.5, 0.25, 0.75];
        let out = resampler.push(&interleaved, 2);
        assert_eq!(out.len(), 2, "two frames");
        assert_eq!(out[0], 0);
        assert!(out[1] > 16_000, "0.5 of full scale, got {}", out[1]);
    }

    /// A source already at 16 kHz is passed through sample for sample.
    #[test]
    fn sixteen_kilohertz_passes_through() {
        let source = sine(RATE, 220.0, 100);
        let mut resampler = Resampler::new(RATE);
        let out = resampler.push(&source, 1);
        assert_eq!(out.len(), source.len());
    }

    /// Chunk boundaries do not lose samples: the same audio in two pushes is the
    /// same length as in one.
    #[test]
    fn a_chunk_boundary_does_not_lose_samples() {
        let source = sine(48_000, 300.0, 400);
        let mut whole = Resampler::new(48_000);
        let all = whole.push(&source, 1).len();
        let mut split = Resampler::new(48_000);
        let half = source.len() / 2;
        let mut pieces = split.push(&source[..half], 1);
        pieces.extend(split.push(&source[half..], 1));
        assert!(
            (pieces.len() as i64 - all as i64).abs() <= 2,
            "split {} vs whole {all}",
            pieces.len()
        );
    }

    /// Clipping is at full scale, not a wrap-around.
    #[test]
    fn loud_samples_clip_instead_of_wrapping() {
        let mut resampler = Resampler::new(RATE);
        let out = resampler.push(&[2.0, -2.0], 1);
        assert_eq!(out, vec![i16::MAX, -i16::MAX]);
    }
}
