//! The last ten minutes of audio, kept so a failed transcription can be retried.
//!
//! The design (07-12, §3.1) asks for exactly this: when the network drops in the
//! middle of a dictation, «lo transcrito se queda» and the same audio can be sent
//! again — «se guardan los últimos 10 minutos de audio». So the session feeds
//! every frame it reads into a ring buffer, the TUI writes it to a WAV when the
//! ear fails, and `/dictation retry` transcribes that file without the person
//! repeating a word.
//!
//! It is a buffer in memory and nothing else: no path, no file, no upload. The
//! file exists only because something failed, and the next dictation starts with
//! a clean one.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::vad::RATE;

/// Ten minutes, the window the design names.
pub(crate) const DEFAULT_LIMIT: Duration = Duration::from_secs(600);

/// A capped buffer of 16 kHz mono samples. Cheap to clone: the session thread
/// pushes into it and the TUI reads a copy when it needs one.
#[derive(Clone)]
pub(crate) struct Recorder {
    samples: Arc<Mutex<VecDeque<i16>>>,
    limit: usize,
}

impl Recorder {
    pub(crate) fn new(limit: Duration) -> Self {
        Self {
            samples: Arc::new(Mutex::new(VecDeque::new())),
            limit: sample_count(limit),
        }
    }

    /// The design's window.
    pub(crate) fn with_default_limit() -> Self {
        Self::new(DEFAULT_LIMIT)
    }

    /// Adds a frame, dropping the oldest audio when the window is full: what a
    /// person would want retried is the end of the dictation, not its start.
    pub(crate) fn push(&self, samples: &[i16]) {
        if samples.is_empty() || self.limit == 0 {
            return;
        }
        let mut buffer = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        for sample in samples {
            if buffer.len() >= self.limit {
                buffer.pop_front();
            }
            buffer.push_back(*sample);
        }
    }

    /// Everything kept, oldest first.
    pub(crate) fn snapshot(&self) -> Vec<i16> {
        self.samples
            .lock()
            .map(|buffer| buffer.iter().copied().collect())
            .unwrap_or_default()
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut buffer) = self.samples.lock() {
            buffer.clear();
        }
    }
}

fn sample_count(limit: Duration) -> usize {
    // Milliseconds, not seconds: a test wants a window of two milliseconds to
    // prove the ring, and the real one is ten minutes either way.
    (limit.as_millis() as usize).saturating_mul(RATE as usize) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten minutes is 9.6 million samples: a second over the window drops a
    /// second of the oldest audio, and never the newest.
    #[test]
    fn the_window_keeps_the_end_of_the_dictation_and_drops_the_start() {
        let recorder = Recorder::new(Duration::from_millis(2)); // 32 samples
        recorder.push(&[1i16; 20]);
        recorder.push(&[2i16; 20]);
        let kept = recorder.snapshot();
        assert_eq!(kept.len(), 32);
        assert_eq!(kept[0], 1, "the first 8 of the old frame went");
        assert_eq!(kept[31], 2, "the newest audio is the one kept");
    }

    /// Nothing said, nothing to retry.
    #[test]
    fn a_fresh_recorder_is_empty_and_a_cleared_one_goes_back_to_it() {
        let recorder = Recorder::with_default_limit();
        assert!(recorder.snapshot().is_empty());
        recorder.push(&[0i16; 160]);
        assert!(!recorder.snapshot().is_empty());
        recorder.clear();
        assert!(recorder.snapshot().is_empty());
    }

    /// The buffer is shared with the session thread, and a clone sees what the
    /// other pushed.
    #[test]
    fn the_session_and_the_tui_see_the_same_audio() {
        let recorder = Recorder::with_default_limit();
        let session_side = recorder.clone();
        std::thread::spawn(move || session_side.push(&[7i16; 32]))
            .join()
            .expect("the thread");
        assert_eq!(recorder.snapshot().len(), 32);
    }
}
