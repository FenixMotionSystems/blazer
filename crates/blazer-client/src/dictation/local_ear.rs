//! The ear on this machine: one `speech worker` process, kept alive.
//!
//! The wire shape and the child process live in
//! [`blazer_common::voice::parakeet`] since lote 137: the server runs the same
//! worker for every client, and two copies of protocol 4 would drift. What is
//! here is what is the TUI's own: where the binary and the model are looked for,
//! the GPU check that refuses to go slow behind the person's back, and the one
//! live worker that survives between dictations.
//!
//! Nothing is downloaded here and no model is named by a nickname: the paths come
//! from [`super::config::DictationSettings`], and a path that is not a file is an
//! error that names it, as `vozap` already does.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use blazer_common::voice::parakeet::{self, SpeechWorker};

use super::config::DictationSettings;
use super::{Ear, EarError, EarName};

/// How long the first `ready` may take: the model is 500 MB and it is loaded and
/// warmed up before the worker answers. The measured first start is 1.0–1.3 s on
/// an iGPU; ten times that is a machine that will not do this today, not a slow
/// one.
pub(crate) const READY_TIMEOUT: Duration = parakeet::READY_TIMEOUT;

/// Builds the worker: a child process at home, a fake in the tests.
type Factory = Box<dyn Fn(&PathBuf, &PathBuf, &str) -> Result<SpeechWorker, EarError> + Send + Sync>;

/// Parakeet TDT 0.6B v3 on this machine, through speech.cpp.
pub(crate) struct LocalEar {
    settings: DictationSettings,
    factory: Factory,
    worker: Mutex<Option<SpeechWorker>>,
    /// The model the live worker is running: a settings change with a live
    /// worker (another model, another device) closes it and starts the new one.
    running: Mutex<Option<(PathBuf, String)>>,
}

impl LocalEar {
    pub(crate) fn new(settings: DictationSettings) -> Self {
        Self::with_factory(settings, Box::new(|binary, model, device| {
            SpeechWorker::spawn(binary, model, device, READY_TIMEOUT).map_err(EarError::from)
        }))
    }

    fn with_factory(settings: DictationSettings, factory: Factory) -> Self {
        Self {
            settings,
            factory,
            worker: Mutex::new(None),
            running: Mutex::new(None),
        }
    }

    /// The binary the settings resolve to, or the error that names what to
    /// install.
    fn binary(&self) -> Result<PathBuf, EarError> {
        self.settings
            .speech_path()
            .ok_or_else(|| EarError::MissingBinary {
                path: self.settings.where_looked_for().0,
            })
    }

    /// speech.cpp's own answer to "which device can run this", the same check
    /// `vozap` makes. It runs the binary with `devices`; nothing else is started.
    fn check_device(&self, binary: &PathBuf) -> Result<(), EarError> {
        if self.settings.device == "cpu" {
            return Ok(());
        }
        let output = Command::new(binary)
            .arg("devices")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| EarError::Refused {
                message: format!("{} devices: {error}", binary.display()),
            })?;
        if !output.status.success() {
            return Err(EarError::Refused {
                message: format!(
                    "{} devices: {}",
                    binary.display(),
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            });
        }
        let listing = String::from_utf8_lossy(&output.stdout);
        let has_gpu = listing.lines().any(|line| {
            matches!(
                line.split_whitespace().nth(1),
                Some("gpu") | Some("igpu")
            )
        });
        if has_gpu || self.settings.device == "auto" {
            Ok(())
        } else {
            Err(EarError::NoGpu)
        }
    }
}

impl Ear for LocalEar {
    fn name(&self) -> EarName {
        EarName::Local
    }

    fn ready(&self) -> Result<(), EarError> {
        let binary = self.binary()?;
        if !binary.is_file() {
            return Err(EarError::MissingBinary {
                path: binary.display().to_string(),
            });
        }
        if !self.settings.model.is_file() {
            return Err(EarError::MissingModel {
                path: self.settings.model.display().to_string(),
            });
        }
        self.check_device(&binary)
    }

    fn open(&self) -> Result<(), EarError> {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let wanted = (self.settings.model.clone(), self.settings.device.clone());
        if worker.is_some() {
            let running = self.running.lock().unwrap_or_else(|e| e.into_inner());
            if running.as_ref() == Some(&wanted) {
                return Ok(());
            }
        }
        if let Some(mut old) = worker.take() {
            old.kill();
        }
        self.ready()?;
        let binary = self.binary()?;
        let started = (self.factory)(&binary, &wanted.0, &wanted.1)?;
        *worker = Some(started);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(wanted);
        Ok(())
    }

    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut (dyn FnMut(&str) + Send),
    ) -> Result<String, EarError> {
        let _ = partial; // speech.cpp answers the phrase whole.
        if pcm.is_empty() {
            return Ok(String::new());
        }
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let worker = guard.as_mut().ok_or_else(|| EarError::Refused {
            message: "the worker is not running".to_string(),
        })?;
        worker
            .transcribe(
                pcm,
                blazer_common::voice::SAMPLE_RATE,
                self.settings.phrase_timeout,
            )
            .map_err(EarError::from)
    }

    fn close(&self) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut running) = worker.take() {
            running.kill();
        }
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::voice::parakeet::WorkerIo;
    use crate::dictation::config::DictationBase;
    use blazer_common::voice::VoiceError;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex as StdMutex};

    /// A worker that answers from a script and remembers what it was told.
    struct FakeWorker {
        answers: VecDeque<String>,
        written: Arc<StdMutex<Vec<String>>>,
    }

    impl FakeWorker {
        fn with(answers: &[&str], written: Arc<StdMutex<Vec<String>>>) -> Self {
            Self {
                answers: answers.iter().map(|line| line.to_string()).collect(),
                written,
            }
        }
    }

    impl WorkerIo for FakeWorker {
        fn write_line(&mut self, line: &str) -> Result<(), VoiceError> {
            self.written.lock().unwrap().push(line.to_string());
            Ok(())
        }

        fn read_line(&mut self, _timeout: Duration) -> Result<String, VoiceError> {
            self.answers.pop_front().ok_or(VoiceError::Timeout { secs: 1 })
        }

        fn kill(&mut self) {}
    }

    /// An ear with a worker already answering `answers`, no process and no disk.
    fn ear_with_answers(answers: &[&str]) -> (LocalEar, Arc<StdMutex<Vec<String>>>) {
        let written = Arc::new(StdMutex::new(Vec::new()));
        let ear = LocalEar::with_factory(
            DictationSettings::resolve_with_for_tests(&DictationBase::default()),
            Box::new(|_, _, _| Err(EarError::NoCapture)),
        );
        *ear.worker.lock().unwrap() = Some(SpeechWorker::with_io(Box::new(FakeWorker::with(
            answers,
            Arc::clone(&written),
        ))));
        (ear, written)
    }

    /// The protocol, as speech.cpp documents it: a chunk, the transcribe line,
    /// and the text in `end`, trimmed. The wire itself is proved in
    /// `blazer-common::voice`; here it is that this ear sends the phrase.
    #[test]
    fn a_phrase_is_a_chunk_then_a_transcribe_and_the_text_comes_from_end() {
        let (ear, written) =
            ear_with_answers(&[r#"{"type":"end","id":"p0","text":" hola mundo ","stop":"complete"}"#]);
        let text = ear
            .transcribe(&vec![0i16; 320], &mut |_| {})
            .expect("text");
        assert_eq!(text, "hola mundo", "trimmed");

        let lines = written.lock().unwrap().clone();
        let chunk: serde_json::Value = serde_json::from_str(&lines[0]).expect("a JSON chunk");
        assert_eq!(chunk["type"], "chunk");
        assert_eq!(chunk["id"], "p0");
        assert_eq!(chunk["seq"], 0);
        let pcm = base64_decode(chunk["pcm"].as_str().unwrap());
        assert_eq!(pcm.len(), 640, "320 samples of 16 bits");
        let request: serde_json::Value = serde_json::from_str(&lines[1]).expect("a JSON request");
        assert_eq!(request["type"], "transcribe");
        assert_eq!(request["id"], "p0");
        assert_eq!(request["sample_rate"], 16000);
    }

    fn base64_decode(text: &str) -> Vec<u8> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(text)
            .expect("base64")
    }

    /// 16-bit little endian, which is what the protocol says `pcm` is.
    #[test]
    fn the_pcm_goes_as_sixteen_bit_little_endian() {
        let (ear, written) =
            ear_with_answers(&[r#"{"type":"end","id":"p0","text":"uno","stop":"complete"}"#]);
        let _ = ear.transcribe(&[1000i16, -2, 32767], &mut |_| {});
        let lines = written.lock().unwrap().clone();
        let chunk: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        let pcm = base64_decode(chunk["pcm"].as_str().unwrap());
        assert_eq!(i16::from_le_bytes([pcm[0], pcm[1]]), 1000);
        assert_eq!(i16::from_le_bytes([pcm[2], pcm[3]]), -2);
        assert_eq!(i16::from_le_bytes([pcm[4], pcm[5]]), 32767);
    }

    /// speech.cpp's refusal is the message, with its code.
    #[test]
    fn a_refusal_says_what_speech_cpp_said() {
        let (ear, _written) = ear_with_answers(&[
            r#"{"type":"error","id":"p0","error":{"code":"out_of_range","option":"sample_rate","message":"too high"}}"#,
        ]);
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("a refusal");
        assert_eq!(
            error,
            EarError::Refused {
                message: "out_of_range: too high".to_string()
            }
        );
    }

    /// A worker that does not answer says so instead of hanging.
    #[test]
    fn a_worker_that_does_not_answer_times_out() {
        let (ear, _written) = ear_with_answers(&[]);
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("no answer");
        assert!(matches!(error, EarError::Timeout { .. }), "got {error:?}");
    }

    /// A line that is not JSON is a defect of the worker, not something to skip.
    #[test]
    fn a_line_that_is_not_json_is_a_protocol_error() {
        let (ear, _written) = ear_with_answers(&["speech worker: parakeet on Vulkan0, ready"]);
        let error = ear
            .transcribe(&vec![0i16; 160], &mut |_| {})
            .expect_err("not JSON");
        assert!(matches!(error, EarError::Protocol { .. }), "got {error:?}");
    }

    /// An empty phrase asks nothing and answers nothing.
    #[test]
    fn an_empty_phrase_does_not_talk_to_the_worker() {
        let (ear, written) = ear_with_answers(&[]);
        assert_eq!(ear.transcribe(&[], &mut |_| {}), Ok(String::new()));
        assert!(written.lock().unwrap().is_empty());
    }

    /// The readiness check names the file and starts nothing.
    #[test]
    fn readiness_names_the_binary_that_is_missing() {
        let settings = DictationSettings::resolve(&DictationBase {
            speech: Some("/no/such/speech".to_string()),
            ..Default::default()
        });
        let ear = LocalEar::new(settings);
        match ear.ready() {
            Err(EarError::MissingBinary { path }) => assert_eq!(path, "/no/such/speech"),
            other => panic!("expected a missing binary, got {other:?}"),
        }
    }

    /// A model that is not there is named too, and no process is started.
    #[test]
    fn a_missing_model_is_named_and_nothing_is_started() {
        let dir = tempfile::tempdir().expect("temp");
        let speech = dir.path().join("speech");
        std::fs::write(&speech, b"#!/bin/sh\nexit 0\n").expect("write");
        let settings = DictationSettings::resolve(&DictationBase {
            speech: Some(speech.display().to_string()),
            model: Some(dir.path().join("nope.gguf").display().to_string()),
            ..Default::default()
        });
        let ear = LocalEar::new(settings);
        match ear.ready() {
            Err(EarError::MissingModel { path }) => assert!(path.ends_with("nope.gguf")),
            other => panic!("expected a missing model, got {other:?}"),
        }
    }

    /// The handshake lives in the shared worker now; this ear still refuses a
    /// `fatal` with speech.cpp's own words when it starts one.
    #[test]
    fn a_worker_that_says_fatal_is_refused_with_its_words() {
        let (ear, _written) = ear_with_answers(&[]);
        let _ = ear;
        let mut worker = SpeechWorker::with_io(Box::new(FakeWorker::with(
            &[r#"{"type":"fatal","error":{"code":"model_file","option":null,"message":"cannot load"}}"#],
            Arc::new(StdMutex::new(Vec::new())),
        )));
        assert_eq!(
            worker.handshake(READY_TIMEOUT),
            Err(VoiceError::Refused {
                message: "model_file: cannot load".to_string()
            })
        );
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use blazer_common::voice::parakeet::WorkerIo;
    use crate::dictation::config::{DictationBase, DictationSettings};
    use blazer_common::voice::VoiceError;
    use std::sync::{Arc, Mutex as StdMutex};

    struct Silent {
        killed: Arc<StdMutex<bool>>,
    }

    impl WorkerIo for Silent {
        fn write_line(&mut self, _line: &str) -> Result<(), VoiceError> {
            Ok(())
        }

        fn read_line(&mut self, _timeout: Duration) -> Result<String, VoiceError> {
            Err(VoiceError::Timeout { secs: 1 })
        }

        fn kill(&mut self) {
            *self.killed.lock().unwrap() = true;
        }
    }

    /// Closing a live ear kills the process and forgets it: nothing of speech.cpp
    /// outlives the dictation the person stopped.
    #[test]
    fn close_kills_the_worker_and_forgets_it() {
        let killed = Arc::new(StdMutex::new(false));
        let ear = LocalEar::with_factory(
            DictationSettings::resolve_with_for_tests(&DictationBase::default()),
            Box::new(|_, _, _| Err(EarError::NoCapture)),
        );
        *ear.worker.lock().unwrap() = Some(SpeechWorker::with_io(Box::new(Silent {
            killed: Arc::clone(&killed),
        })));
        ear.close();
        assert!(*killed.lock().unwrap(), "the process was killed");
        assert!(ear.worker.lock().unwrap().is_none(), "and forgotten");
    }
}

#[cfg(test)]
mod real_worker {
    use super::*;
    use crate::dictation::config::DictationBase;
    use crate::dictation::microphone::AudioSource as _;

    /// The real `speech worker`, the real model, one phrase: the handshake and
    /// the protocol against speech.cpp itself, not against the fake.
    ///
    /// Ignored on purpose — it needs the binary and a 500 MB model installed, and
    /// no suite may require that. It runs when somebody wants to check the wire
    /// shape after upgrading speech.cpp:
    ///
    /// ```text
    /// BLAZER_DICTATION_TEST_WAV=/ruta/a/una-frase.wav \
    ///     cargo test -p blazer-client --bin blazer the_real_worker -- --ignored
    /// ```
    ///
    /// The WAV has to be 16 kHz mono 16-bit (the tests' reader says so).
    #[test]
    #[ignore]
    fn the_real_worker_answers_a_phrase() {
        let path = match std::env::var("BLAZER_DICTATION_TEST_WAV") {
            Ok(path) => PathBuf::from(path),
            Err(_) => return,
        };
        let mut source = crate::dictation::test_support::WavSource::open(&path)
            .expect("the WAV the environment points at");
        let mut samples = Vec::new();
        loop {
            match source.read() {
                crate::dictation::Reading::Samples(chunk) => samples.extend(chunk),
                crate::dictation::Reading::End => break,
                crate::dictation::Reading::Failed => panic!("the WAV failed"),
            }
        }
        let settings = DictationSettings::resolve(&DictationBase::default());
        let ear = LocalEar::new(settings);
        ear.open().expect("speech worker comes up");
        let mut partials = 0;
        let text = ear
            .transcribe(&samples, &mut |_| partials += 1)
            .expect("the phrase");
        ear.close();
        assert_eq!(partials, 0, "speech.cpp answers the phrase whole");
        assert!(!text.trim().is_empty(), "some text came back");
        eprintln!("the worker said: {text}");
    }
}
