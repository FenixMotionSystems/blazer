//! Where a phrase begins and ends, by energy.
//!
//! speech.cpp's Silero knows whether there is a voice, not whose it is, and a
//! subprocess that cuts on its own cannot be interrupted mid-silence. So the
//! detector is ours, with the numbers the voice bench measured on 05-12 and the
//! design went with:
//!
//! - **240 ms of pre-roll**: the phrase starts before the first frame that
//!   crossed the threshold, or the first consonant is lost.
//! - **160 ms to start**: a click, a keyboard, a door does not open a phrase.
//! - **500 ms of silence to close it**: less than that cuts words in half, more
//!   delays the text.
//! - **30 s per phrase at most**: a long dictation keeps producing text instead
//!   of waiting for the end of a monologue.
//!
//! The level it reports is the loudness of the frame, for the meter in the
//! status bar, and it comes at most ten times a second.

use std::collections::VecDeque;

/// 16 kHz, in samples: ten milliseconds. Every number below is counted in
/// frames, which is what makes the tests exact.
pub(crate) const FRAME: usize = 160;
/// The rate speech.cpp and the model want.
pub(crate) const RATE: u32 = 16_000;

#[derive(Clone, Copy, Debug)]
pub(crate) struct DetectorConfig {
    /// Audio kept before the first frame that crosses the threshold.
    pub(crate) preroll_ms: u32,
    /// How long the voice has to last before a phrase opens.
    pub(crate) start_ms: u32,
    /// Silence that closes the phrase.
    pub(crate) silence_ms: u32,
    /// The longest phrase: it is cut and the next one starts.
    pub(crate) max_phrase_ms: u32,
    /// RMS, as a fraction of full scale, where a frame counts as voice.
    pub(crate) threshold: f32,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            preroll_ms: 240,
            start_ms: 160,
            silence_ms: 500,
            max_phrase_ms: 30_000,
            threshold: 0.02,
        }
    }
}

/// What the detector saw in the audio it was given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The voice has lasted long enough: a phrase is open.
    SpeechStarted,
    /// A phrase, ready for the ear.
    Phrase(Vec<i16>),
    /// How loud, 0..=100.
    Level(u8),
}

pub(crate) struct PhraseDetector {
    config: DetectorConfig,
    /// Samples heard but not framed yet.
    pending: Vec<i16>,
    /// The tail of the audio, so a phrase can begin before the frame that
    /// opened it: `preroll + start` milliseconds.
    history: VecDeque<i16>,
    history_cap: usize,
    /// Frames of voice in a row while idle.
    voiced_run: usize,
    /// Frames of silence in a row while a phrase is open.
    silent_run: usize,
    speaking: bool,
    /// The phrase being collected.
    phrase: Vec<i16>,
    /// Frames since the last level was reported.
    since_level: usize,
}

impl PhraseDetector {
    pub(crate) fn new(config: DetectorConfig) -> Self {
        let history_cap = samples_of(config.preroll_ms + config.start_ms);
        Self {
            config,
            pending: Vec::new(),
            history: VecDeque::with_capacity(history_cap),
            history_cap,
            voiced_run: 0,
            silent_run: 0,
            speaking: false,
            phrase: Vec::new(),
            since_level: 0,
        }
    }

    /// Feeds audio and returns what came out of it, in order.
    pub(crate) fn push(&mut self, samples: &[i16]) -> Vec<Step> {
        self.pending.extend_from_slice(samples);
        let mut steps = Vec::new();
        while self.pending.len() >= FRAME {
            let frame: Vec<i16> = self.pending.drain(..FRAME).collect();
            self.frame(&frame, &mut steps);
        }
        steps
    }

    /// Closes a phrase that is open when the source ends, so a dictation that
    /// stops right after a word does not lose it.
    pub(crate) fn flush(&mut self) -> Option<Vec<i16>> {
        if !self.speaking {
            return None;
        }
        self.speaking = false;
        self.voiced_run = 0;
        self.silent_run = 0;
        let phrase = std::mem::take(&mut self.phrase);
        (!phrase.is_empty()).then_some(phrase)
    }

    fn frame(&mut self, frame: &[i16], steps: &mut Vec<Step>) {
        let loud = rms(frame);
        let voiced = loud >= self.config.threshold;

        self.history.extend(frame.iter().copied());
        while self.history.len() > self.history_cap {
            self.history.pop_front();
        }

        if self.speaking {
            self.phrase.extend_from_slice(frame);
            if voiced {
                self.silent_run = 0;
            } else {
                self.silent_run += 1;
            }
            let silence_closes = self.silent_run * FRAME >= samples_of(self.config.silence_ms);
            let length_closes = self.phrase.len() >= samples_of(self.config.max_phrase_ms);
            if silence_closes || length_closes {
                steps.push(Step::Phrase(std::mem::take(&mut self.phrase)));
                self.speaking = false;
                self.voiced_run = 0;
                self.silent_run = 0;
            }
        } else if voiced {
            self.voiced_run += 1;
            if self.voiced_run * FRAME >= samples_of(self.config.start_ms) {
                self.speaking = true;
                self.voiced_run = 0;
                self.silent_run = 0;
                // The pre-roll and the frames that opened the phrase, which the
                // history has been keeping for exactly this.
                self.phrase = self.history.iter().copied().collect();
                steps.push(Step::SpeechStarted);
            }
        } else {
            self.voiced_run = 0;
        }

        self.since_level += 1;
        if self.since_level * FRAME >= samples_of(100) {
            self.since_level = 0;
            steps.push(Step::Level(level_of(loud)));
        }
    }
}

fn samples_of(ms: u32) -> usize {
    (RATE as usize * ms as usize) / 1000
}

/// Root mean square of the frame, as a fraction of full scale.
fn rms(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f64 = frame
        .iter()
        .map(|sample| {
            let value = f64::from(*sample) / f64::from(i16::MAX);
            value * value
        })
        .sum();
    (sum / frame.len() as f64).sqrt() as f32
}

/// The meter's number: a square root keeps a quiet voice visible on the bar
/// (linear RMS spends the bottom fifth of the scale on everything below a
/// normal speaking level).
fn level_of(rms: f32) -> u8 {
    ((rms.sqrt() * 140.0).round() as i32).clamp(0, 100) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(ms: u32, amplitude: f32) -> Vec<i16> {
        let samples = samples_of(ms);
        (0..samples)
            .map(|i| {
                let phase =
                    std::f32::consts::TAU * 220.0 * i as f32 / RATE as f32;
                (phase.sin() * amplitude * f32::from(i16::MAX)) as i16
            })
            .collect()
    }

    fn silence(ms: u32) -> Vec<i16> {
        vec![0; samples_of(ms)]
    }

    fn phrases(steps: &[Step]) -> Vec<usize> {
        steps
            .iter()
            .filter_map(|step| match step {
                Step::Phrase(pcm) => Some(pcm.len()),
                _ => None,
            })
            .collect()
    }

    /// A second of voice between silences is one phrase, and it starts with the
    /// pre-roll and the frames that opened it.
    #[test]
    fn a_second_of_voice_between_silences_is_one_phrase_with_its_preroll() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let mut steps = detector.push(&silence(500));
        assert!(
            !steps.iter().any(|step| matches!(step, Step::SpeechStarted)),
            "silence opens nothing, got {steps:?}"
        );
        steps.extend(detector.push(&tone(1000, 0.3)));
        assert!(
            steps.iter().any(|step| matches!(step, Step::SpeechStarted)),
            "the voice opens a phrase"
        );
        steps.extend(detector.push(&silence(1000)));
        let lengths = phrases(&steps);
        assert_eq!(lengths.len(), 1, "one phrase, got {steps:?}");
        // Pre-roll (240 ms) + the voice (1000 ms) + the silence that closed it
        // (500 ms). The 160 ms the start window waited are part of the voice:
        // the history handed them over when the phrase opened.
        assert_eq!(lengths[0], samples_of(240 + 1000 + 500));
    }

    /// A click shorter than the start window opens nothing.
    #[test]
    fn a_click_under_the_start_window_opens_no_phrase() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let mut steps = detector.push(&silence(200));
        steps.extend(detector.push(&tone(100, 0.3)));
        steps.extend(detector.push(&silence(1000)));
        assert!(
            !steps.iter().any(|step| matches!(step, Step::SpeechStarted)),
            "100 ms of voice is under the 160 ms start window, got {steps:?}"
        );
        assert!(phrases(&steps).is_empty());
    }

    /// Two phrases separated by a pause are two phrases.
    #[test]
    fn a_pause_between_two_voices_gives_two_phrases() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let mut audio = silence(300);
        audio.extend(tone(400, 0.3));
        audio.extend(silence(900));
        audio.extend(tone(400, 0.3));
        audio.extend(silence(900));
        let lengths = phrases(&detector.push(&audio));
        assert_eq!(lengths.len(), 2, "two voices, two phrases: {lengths:?}");
    }

    /// A monologue is cut every 30 s instead of waiting for a silence that may
    /// never come.
    #[test]
    fn a_long_monologue_is_cut_every_thirty_seconds() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let lengths = phrases(&detector.push(&tone(31_000, 0.3)));
        assert_eq!(lengths.len(), 1, "one cut within 31 s, got {lengths:?}");
        assert_eq!(
            lengths[0],
            samples_of(30_000),
            "the first phrase is the 30 s limit"
        );
    }

    /// The level comes ten times a second at most, is zero in silence and full
    /// at full scale.
    #[test]
    fn the_level_comes_ten_times_a_second_and_reads_the_loudness() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let quiet = detector.push(&silence(1000));
        let levels: Vec<u8> = quiet
            .iter()
            .filter_map(|step| match step {
                Step::Level(level) => Some(*level),
                _ => None,
            })
            .collect();
        assert_eq!(levels.len(), 10, "1000 ms at 100 ms each, got {levels:?}");
        assert!(levels.iter().all(|level| *level == 0), "silence is zero");

        let loud = detector.push(&tone(100, 0.9));
        let peak = loud
            .iter()
            .filter_map(|step| match step {
                Step::Level(level) => Some(*level),
                _ => None,
            })
            .max()
            .expect("a level for the loud frame");
        assert!(peak >= 80, "a loud frame reads high, got {peak}");
    }

    /// A phrase still open when the source ends is handed over, not lost.
    #[test]
    fn a_phrase_open_at_the_end_is_flushed() {
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        detector.push(&tone(500, 0.3));
        let flushed = detector.flush().expect("a phrase");
        assert!(flushed.len() >= samples_of(500));
        assert!(detector.flush().is_none(), "only once");
    }

    /// Frames arrive in whatever sizes the device gives: one burst of 37
    /// samples at a time is the same audio as all of it at once.
    #[test]
    fn the_frame_size_of_the_caller_does_not_change_the_phrases() {
        let audio = {
            let mut audio = silence(300);
            audio.extend(tone(600, 0.3));
            audio.extend(silence(900));
            audio
        };
        let whole = phrases(&PhraseDetector::new(DetectorConfig::default()).push(&audio));
        let mut detector = PhraseDetector::new(DetectorConfig::default());
        let mut pieces = Vec::new();
        for chunk in audio.chunks(37) {
            pieces.extend(detector.push(chunk));
        }
        assert_eq!(phrases(&pieces), whole);
        assert_eq!(whole.len(), 1);
    }
}
