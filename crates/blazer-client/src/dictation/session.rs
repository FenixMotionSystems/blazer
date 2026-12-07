//! The thread that joins the microphone and the ear.
//!
//! One dictation is one thread: it reads the source, cuts the phrases with the
//! detector, hands each closed phrase to the ear, and sends the text to the TUI
//! as a [`DictationEvent`]. It stops when the person says so, when the ear
//! breaks, or when one of the two limits of the design is reached (60 s without a
//! word, ten minutes in total).
//!
//! Nothing here sends anything and nothing here touches the composer: the TUI
//! decides what to do with the text, and the text is never submitted on its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use super::recorder::Recorder;
use super::vad::{DetectorConfig, PhraseDetector, Step};
use super::{AudioSource, DictationEvent, Ear, EarError, Reading, StopReason};

/// How long a dictation may run and how long it may be quiet. From the design:
/// Claude Code's own numbers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// No word for this long stops it.
    pub(crate) silence: Duration,
    /// The whole dictation stops here.
    pub(crate) total: Duration,
    /// The detector's numbers.
    pub(crate) detector: DetectorConfig,
}

/// A running dictation. Dropping it asks it to stop; the thread ends on its own
/// within one read of the source.
pub(crate) struct Session {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// Starts listening over a fresh recorder. The TUI wants the handle (it
    /// writes the WAV), so it calls [`Session::start_recording`]; this is the
    /// short form the tests and any caller that does not care use.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn start(
        source: Box<dyn AudioSource>,
        ear: Arc<dyn Ear>,
        limits: Limits,
        events: UnboundedSender<DictationEvent>,
    ) -> Self {
        Self::start_recording(source, ear, limits, events, Recorder::with_default_limit())
    }

    /// [`Session::start`] over a recorder of the caller's: the TUI keeps the
    /// handle to write the WAV when the ear fails, and the tests keep one to
    /// prove what was heard is what would be retried.
    pub(crate) fn start_recording(
        source: Box<dyn AudioSource>,
        ear: Arc<dyn Ear>,
        limits: Limits,
        events: UnboundedSender<DictationEvent>,
        recorder: Recorder,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("dictation".to_string())
                .spawn(move || run(source, ear, limits, stop, events, recorder))
                .ok()
        };
        Self { stop, thread }
    }

    /// Asks the thread to stop. It answers with
    /// [`StopReason::Stopped`](super::StopReason::Stopped).
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Whether the thread is still listening.
    pub(crate) fn is_running(&self) -> bool {
        self.thread
            .as_ref()
            .map(|thread| !thread.is_finished())
            .unwrap_or(false)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Never join: the thread may be inside a source read or a phrase in the
        // ear, and the TUI must not wait for it to draw a frame.
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(
    mut source: Box<dyn AudioSource>,
    ear: Arc<dyn Ear>,
    limits: Limits,
    stop: Arc<AtomicBool>,
    events: UnboundedSender<DictationEvent>,
    recorder: Recorder,
) {
    let send = |event: DictationEvent| {
        let _ = events.send(event);
    };

    send(DictationEvent::Preparing);
    if let Err(error) = ear.open() {
        source.close();
        send(DictationEvent::Finished(StopReason::Ear(error)));
        return;
    }
    send(DictationEvent::Listening);

    let mut detector = PhraseDetector::new(limits.detector);
    let started = Instant::now();
    let mut last_word = Instant::now();

    loop {
        if stop.load(Ordering::Relaxed) {
            end(&ear, &mut source, &send, StopReason::Stopped);
            return;
        }
        if started.elapsed() >= limits.total {
            end(&ear, &mut source, &send, StopReason::TooLong);
            return;
        }
        if last_word.elapsed() >= limits.silence {
            end(&ear, &mut source, &send, StopReason::Silence);
            return;
        }

        let reading = source.read();
        let samples = match reading {
            Reading::Samples(samples) => {
                // The retry window: every frame, silence included, because the
                // WAV has to sound like what the person said.
                recorder.push(&samples);
                samples
            }
            Reading::End => {
                // A phrase still open when the audio ends is not thrown away.
                if let Some(phrase) = detector.flush() {
                    transcribe(&ear, &send, &phrase);
                }
                end(&ear, &mut source, &send, StopReason::SourceEnded);
                return;
            }
            Reading::Failed => {
                end(&ear, &mut source, &send, StopReason::NoMicrophone);
                return;
            }
        };
        for step in detector.push(&samples) {
            match step {
                Step::Level(level) => send(DictationEvent::Level(level)),
                Step::SpeechStarted => last_word = Instant::now(),
                Step::Phrase(phrase) => {
                    last_word = Instant::now();
                    if let Some(reason) = transcribe(&ear, &send, &phrase) {
                        end(&ear, &mut source, &send, reason);
                        return;
                    }
                }
            }
        }
    }
}

/// Sends one phrase to the ear and its text on. `Some(reason)` when the dictation
/// has to stop.
fn transcribe(
    ear: &Arc<dyn Ear>,
    send: &(dyn Fn(DictationEvent) + Send + Sync),
    phrase: &[i16],
) -> Option<StopReason> {
    send(DictationEvent::Transcribing);
    let mut partial = |text: &str| {
        send(DictationEvent::Text {
            text: text.to_string(),
            partial: true,
        });
    };
    match ear.transcribe(phrase, &mut partial) {
        Ok(text) => {
            let text = text.trim().to_string();
            if !text.is_empty() {
                send(DictationEvent::Text {
                    text,
                    partial: false,
                });
            }
            None
        }
        Err(EarError::Cancelled) => Some(StopReason::Stopped),
        Err(error) => Some(StopReason::Ear(error)),
    }
}

fn end(
    ear: &Arc<dyn Ear>,
    source: &mut Box<dyn AudioSource>,
    send: &(dyn Fn(DictationEvent) + Send + Sync),
    reason: StopReason,
) {
    source.close();
    ear.close();
    send(DictationEvent::Finished(reason));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::test_support::{FakeEar, WavSource};
    use crate::dictation::vad::RATE;

    fn limits() -> Limits {
        Limits {
            silence: Duration::from_secs(60),
            total: Duration::from_secs(600),
            detector: DetectorConfig::default(),
        }
    }

    /// Runs a session to its end and gives back what the TUI would have seen.
    fn events_of(source: Box<dyn AudioSource>, ear: Arc<FakeEar>, limits: Limits) -> Vec<DictationEvent> {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let session = Session::start(source, ear, limits, tx);
        let collected = collect(rx);
        drop(session);
        collected
    }

    fn collect(mut rx: tokio::sync::mpsc::UnboundedReceiver<DictationEvent>) -> Vec<DictationEvent> {
        let mut collected = Vec::new();
        while let Ok(event) = rx.try_recv() {
            collected.push(event);
        }
        // The thread is fast, but not always done: wait for the end.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match rx.try_recv() {
                Ok(event) => collected.push(event),
                Err(_) => {
                    if collected
                        .iter()
                        .any(|event| matches!(event, DictationEvent::Finished(_)))
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
        collected
    }

    fn texts(events: &[DictationEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                DictationEvent::Text { text, partial } if !partial => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// A WAV with two voices and a pause between them, through a fake ear: the
    /// TUI sees the text of both phrases and an ending that is not a failure.
    #[test]
    fn a_wav_with_two_phrases_gives_two_texts_and_a_clean_end() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("dos-frases.wav");
        let mut audio = crate::dictation::test_support::silence(300);
        audio.extend(crate::dictation::test_support::tone(500, 0.3));
        audio.extend(crate::dictation::test_support::silence(900));
        audio.extend(crate::dictation::test_support::tone(500, 0.3));
        audio.extend(crate::dictation::test_support::silence(900));
        crate::dictation::test_support::write_wav_pcm16(&path, &audio);

        let ear = Arc::new(FakeEar::with_texts(&["arregla el test", "y mira la rama"]));
        let events = events_of(Box::new(WavSource::open(&path).expect("the WAV")), Arc::clone(&ear), limits());

        assert_eq!(
            texts(&events),
            vec!["arregla el test".to_string(), "y mira la rama".to_string()]
        );
        assert_eq!(ear.opened(), 1, "one process for the whole dictation");
        assert_eq!(ear.transcribed(), 2);
        assert_eq!(ear.closed(), 1);
        assert_eq!(
            events.last(),
            Some(&DictationEvent::Finished(StopReason::SourceEnded))
        );
        assert!(events.contains(&DictationEvent::Listening));
    }

    /// One live ear for a whole dictation, whatever the number of phrases: that
    /// is what the report measured against a process per phrase.
    #[test]
    fn the_ear_opens_once_for_many_phrases() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("tres.wav");
        let mut audio = crate::dictation::test_support::silence(300);
        for _ in 0..3 {
            audio.extend(crate::dictation::test_support::tone(400, 0.3));
            audio.extend(crate::dictation::test_support::silence(900));
        }
        crate::dictation::test_support::write_wav_pcm16(&path, &audio);
        let ear = Arc::new(FakeEar::with_texts(&["uno", "dos", "tres"]));
        let events = events_of(Box::new(WavSource::open(&path).expect("the WAV")), Arc::clone(&ear), limits());
        assert_eq!(texts(&events).len(), 3);
        assert_eq!(ear.opened(), 1);
        assert_eq!(ear.transcribed(), 3);
    }

    /// No microphone is said with its reason, and the ear is closed.
    #[test]
    fn a_source_that_fails_ends_with_no_microphone() {
        let ear = Arc::new(FakeEar::with_texts(&[]));
        let events = events_of(
            Box::new(crate::dictation::test_support::BrokenSource),
            Arc::clone(&ear),
            limits(),
        );
        assert_eq!(
            events.last(),
            Some(&DictationEvent::Finished(StopReason::NoMicrophone))
        );
        assert_eq!(ear.closed(), 1);
    }

    /// An ear that cannot start says so, and the microphone is closed.
    #[test]
    fn an_ear_that_cannot_start_ends_with_its_reason() {
        let ear = Arc::new(FakeEar::failing(EarError::MissingModel {
            path: "/no/such/parakeet.gguf".to_string(),
        }));
        let events = events_of(
            Box::new(crate::dictation::test_support::EndlessSilence),
            Arc::clone(&ear),
            limits(),
        );
        assert_eq!(
            events.last(),
            Some(&DictationEvent::Finished(StopReason::Ear(
                EarError::MissingModel {
                    path: "/no/such/parakeet.gguf".to_string()
                }
            )))
        );
    }

    /// Stopping while it listens ends with `Stopped`, not with a failure.
    #[test]
    fn stopping_ends_with_stopped() {
        let ear = Arc::new(FakeEar::with_texts(&[]));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let speaker: Arc<dyn Ear> = Arc::clone(&ear) as Arc<dyn Ear>;
        let session = Session::start(
            Box::new(crate::dictation::test_support::EndlessSilence),
            speaker,
            limits(),
            tx,
        );
        std::thread::sleep(Duration::from_millis(50));
        session.stop();
        let mut last = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(event) = rx.try_recv() {
                last = Some(event);
                if matches!(last, Some(DictationEvent::Finished(_))) {
                    break;
                }
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(last, Some(DictationEvent::Finished(StopReason::Stopped)));
    }

    /// 60 s without a word stops it, and the reason says that and not "error".
    #[test]
    fn a_minute_without_a_word_stops_with_its_reason() {
        let ear = Arc::new(FakeEar::with_texts(&[]));
        let short = Limits {
            silence: Duration::from_millis(80),
            ..limits()
        };
        let events = events_of(
            Box::new(crate::dictation::test_support::EndlessSilence),
            ear,
            short,
        );
        assert_eq!(
            events.last(),
            Some(&DictationEvent::Finished(StopReason::Silence))
        );
    }

    /// The total limit stops it, and says which limit it was.
    #[test]
    fn the_total_limit_stops_with_its_own_reason() {
        let ear = Arc::new(FakeEar::with_texts(&[]));
        let short = Limits {
            silence: Duration::from_secs(60),
            total: Duration::from_millis(120),
            detector: DetectorConfig::default(),
        };
        let events = events_of(Box::new(crate::dictation::test_support::EndlessVoice), ear, short);
        assert_eq!(
            events.last(),
            Some(&DictationEvent::Finished(StopReason::TooLong))
        );
    }

    /// A phrase still open when the file ends is transcribed, not dropped.
    #[test]
    fn a_phrase_open_at_the_end_of_the_wav_still_arrives() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("corta.wav");
        let audio = crate::dictation::test_support::tone(700, 0.3);
        crate::dictation::test_support::write_wav_pcm16(&path, &audio);
        let ear = Arc::new(FakeEar::with_texts(&["sin silencio al final"]));
        let events = events_of(Box::new(WavSource::open(&path).expect("the WAV")), Arc::clone(&ear), limits());
        assert_eq!(texts(&events), vec!["sin silencio al final".to_string()]);
        assert_eq!(ear.transcribed(), 1);
        let _ = RATE;
    }

    /// A streaming ear's partials reach the TUI marked as partial, and only the
    /// whole phrase is the text that goes into the box.
    #[test]
    fn partials_are_marked_and_do_not_replace_the_phrase() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("una-frase.wav");
        let mut audio = crate::dictation::test_support::silence(300);
        audio.extend(crate::dictation::test_support::tone(500, 0.3));
        audio.extend(crate::dictation::test_support::silence(900));
        crate::dictation::test_support::write_wav_pcm16(&path, &audio);

        let ear = Arc::new(FakeEar::streaming("arregla", "arregla el test"));
        let events = events_of(
            Box::new(WavSource::open(&path).expect("the WAV")),
            Arc::clone(&ear),
            limits(),
        );
        let partials: Vec<&String> = events
            .iter()
            .filter_map(|event| match event {
                DictationEvent::Text { text, partial } if *partial => Some(text),
                _ => None,
            })
            .collect();
        assert!(!partials.is_empty(), "the streaming ear reports as it goes");
        assert_eq!(texts(&events).first().map(String::as_str), Some("arregla el test"));
    }
}
