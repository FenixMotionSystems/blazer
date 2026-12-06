//! The ear on this machine: one `speech worker` process, kept alive.
//!
//! speech.cpp's `worker` speaks JSON Lines on stdin and stdout (protocol 4): it
//! loads the model once, warms it up, and then takes one recognition request per
//! phrase. That is what makes dictation usable — a process per phrase pays the
//! model load every time, and the report of lot 143 measured 866–1020 ms against
//! a median of 338 ms in one live process for the same 30 phrases.
//!
//! The wire shape, from `docs/worker.md` of speech.cpp:
//!
//! ```text
//! out {"type":"ready","protocol":4,"version":"0.11.4",...}
//! in  {"type":"chunk","id":"f1","seq":0,"pcm":"<base64 of 16-bit LE mono>"}
//! in  {"type":"transcribe","id":"f1","sample_rate":16000}
//! out {"type":"end","id":"f1","text":"...","stop":"complete"}
//! ```
//!
//! Nothing is downloaded here and no model is named by a nickname: the paths come
//! from [`super::DictationSettings`], and a path that is not a file is an error
//! that names it, as `vozap` already does.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;

use super::{Ear, EarError, EarName};
use crate::dictation::config::DictationSettings;
use crate::dictation::vad::RATE;

/// How long the first `ready` may take: the model is 500 MB and it is loaded and
/// warmed up before the worker answers. The measured first start is 1.0–1.3 s on
/// an iGPU; ten times that is a machine that will not do this today, not a slow
/// one.
const READY_TIMEOUT: Duration = Duration::from_secs(120);

/// The lines of a worker one request at a time. A pipe pair, in the tests; a
/// child process, at home.
pub(crate) trait WorkerIo: Send {
    /// Writes one JSON line.
    fn write_line(&mut self, line: &str) -> Result<(), EarError>;
    /// The next line, or an error when it does not arrive in time.
    fn read_line(&mut self, timeout: Duration) -> Result<String, EarError>;
    /// The last thing the process wrote to its error stream, for the message a
    /// person reads when it dies.
    fn diagnostics(&self) -> String {
        String::new()
    }
    /// Ends whatever is running.
    fn kill(&mut self);
}

/// A real `speech worker` child process.
struct ChildWorker {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    stderr: Arc<Mutex<Vec<String>>>,
}

impl ChildWorker {
    fn spawn(binary: &PathBuf, model: &PathBuf, device: &str) -> Result<Self, EarError> {
        let mut command = Command::new(binary);
        command
            .arg("worker")
            .arg(model)
            .arg("--device")
            .arg(device)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| EarError::Refused {
            message: format!("{}: {error}", binary.display()),
        })?;
        let stdin = child.stdin.take().ok_or_else(|| EarError::Refused {
            message: "no stdin on the worker".to_string(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| EarError::Refused {
            message: "no stdout on the worker".to_string(),
        })?;

        // The protocol goes to a channel: a pipe read cannot time out with std,
        // and a worker that hangs must not hang the dictation.
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("dictation-worker-stdout".to_string())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) => {
                            if tx.send(line).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })
            .ok();

        // Every log of speech.cpp goes to stderr, and a full pipe blocks the
        // process: keep the last lines and drop the rest.
        let stderr = Arc::new(Mutex::new(Vec::new()));
        if let Some(mut error_pipe) = child.stderr.take() {
            let seen = Arc::clone(&stderr);
            std::thread::Builder::new()
                .name("dictation-worker-stderr".to_string())
                .spawn(move || {
                    let mut buffer = String::new();
                    if error_pipe.read_to_string(&mut buffer).is_ok() {
                        let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
                        for line in buffer.lines().rev().take(3) {
                            seen.insert(0, line.to_string());
                        }
                    }
                })
                .ok();
        }

        Ok(Self {
            child,
            stdin,
            lines: rx,
            stderr,
        })
    }
}

impl WorkerIo for ChildWorker {
    fn write_line(&mut self, line: &str) -> Result<(), EarError> {
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .map_err(|error| EarError::Died {
                message: error.to_string(),
            })
    }

    fn read_line(&mut self, timeout: Duration) -> Result<String, EarError> {
        match self.lines.recv_timeout(timeout) {
            Ok(line) => Ok(line),
            Err(RecvTimeoutError::Timeout) => Err(EarError::Timeout {
                secs: timeout.as_secs(),
            }),
            Err(RecvTimeoutError::Disconnected) => {
                let why = self.diagnostics();
                Err(EarError::Died {
                    message: if why.is_empty() {
                        "the worker closed its output".to_string()
                    } else {
                        why
                    },
                })
            }
        }
    }

    fn diagnostics(&self) -> String {
        self.stderr
            .lock()
            .map(|lines| lines.join(" · "))
            .unwrap_or_default()
    }

    fn kill(&mut self) {
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Builds the transport. The tests hand in a fake; production spawns the child.
type Factory = Box<dyn Fn(&PathBuf, &PathBuf, &str) -> Result<Box<dyn WorkerIo>, EarError> + Send + Sync>;

/// Parakeet TDT 0.6B v3 on this machine, through speech.cpp.
pub(crate) struct LocalEar {
    settings: DictationSettings,
    factory: Factory,
    worker: Mutex<Option<Box<dyn WorkerIo>>>,
    /// The request ids: unique for the life of the process, so an answer from a
    /// phrase that timed out cannot be taken for the next one.
    next_id: std::sync::atomic::AtomicU64,
    /// The model the live worker is running: a settings change with a live
    /// worker (another model, another device) closes it and starts the new one.
    running: Mutex<Option<(PathBuf, String)>>,
}

impl LocalEar {
    pub(crate) fn new(settings: DictationSettings) -> Self {
        Self::with_factory(settings, Box::new(|binary, model, device| {
            ChildWorker::spawn(binary, model, device).map(|worker| Box::new(worker) as Box<dyn WorkerIo>)
        }))
    }

    fn with_factory(settings: DictationSettings, factory: Factory) -> Self {
        Self {
            settings,
            factory,
            worker: Mutex::new(None),
            next_id: std::sync::atomic::AtomicU64::new(0),
            running: Mutex::new(None),
        }
    }

    /// The binary the settings resolve to, or the error that names what to
    /// install.
    fn binary(&self) -> Result<PathBuf, EarError> {
        self.settings
            .speech_path()
            .ok_or_else(|| EarError::MissingBinary {
                path: self
                    .settings
                    .where_looked_for()
                    .0,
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

    /// The handshake: wait for `ready`, or say what the worker said instead.
    fn handshake(&self, worker: &mut Box<dyn WorkerIo>) -> Result<(), EarError> {
        let line = worker.read_line(READY_TIMEOUT)?;
        let message = parse(&line)?;
        match message.get("type").and_then(Value::as_str) {
            Some("ready") => Ok(()),
            Some("fatal") => Err(fatal(&message)),
            _ => Err(EarError::Protocol {
                message: format!("expected ready, got {line}"),
            }),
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
        let mut started = (self.factory)(&binary, &wanted.0, &wanted.1)?;
        if let Err(error) = self.handshake(&mut started) {
            started.kill();
            return Err(error);
        }
        *worker = Some(started);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(wanted);
        Ok(())
    }

    fn transcribe(
        &self,
        pcm: &[i16],
        partial: &mut dyn FnMut(&str),
    ) -> Result<String, EarError> {
        let _ = partial; // speech.cpp answers the phrase whole.
        if pcm.is_empty() {
            return Ok(String::new());
        }
        let mut guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        let worker = guard.as_mut().ok_or_else(|| EarError::Refused {
            message: "the worker is not running".to_string(),
        })?;

        let mut bytes = Vec::with_capacity(pcm.len() * 2);
        for sample in pcm {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let id = format!(
            "p{}",
            self.next_id
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let chunk = format!(
            "{{\"type\":\"chunk\",\"id\":\"{id}\",\"seq\":0,\"pcm\":\"{}\"}}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        );
        worker.write_line(&chunk)?;
        worker.write_line(&format!(
            "{{\"type\":\"transcribe\",\"id\":\"{id}\",\"sample_rate\":{RATE}}}"
        ))?;

        loop {
            let line = worker.read_line(self.settings.phrase_timeout)?;
            let message = parse(&line)?;
            match message.get("type").and_then(Value::as_str) {
                Some("fatal") => return Err(fatal(&message)),
                Some("progress") => continue,
                Some("end") if message.get("id").and_then(Value::as_str) == Some(id.as_str()) => {
                    return Ok(message
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .trim()
                        .to_string());
                }
                Some("error") if message.get("id").and_then(Value::as_str) == Some(id.as_str()) => {
                    return Err(fatal(&message));
                }
                Some("cancelled") => return Err(EarError::Cancelled),
                // A line of another request, a `ready` echo, anything the
                // protocol allows to arrive here: not ours, keep reading.
                _ => continue,
            }
        }
    }

    fn close(&self) {
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut running) = worker.take() {
            running.kill();
        }
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

fn parse(line: &str) -> Result<Value, EarError> {
    serde_json::from_str::<Value>(line).map_err(|_| EarError::Protocol {
        message: format!("not JSON: {line}"),
    })
}

/// speech.cpp's own words for a refusal, with its code so the message says
/// something a person can act on.
fn fatal(message: &Value) -> EarError {
    let error = message.get("error").cloned().unwrap_or(Value::Null);
    let code = error.get("code").and_then(Value::as_str).unwrap_or("error");
    let detail = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no message");
    EarError::Refused {
        message: format!("{code}: {detail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictation::config::DictationBase;
    use std::collections::VecDeque;
    use std::sync::Mutex as StdMutex;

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
        fn write_line(&mut self, line: &str) -> Result<(), EarError> {
            self.written.lock().unwrap().push(line.to_string());
            Ok(())
        }

        fn read_line(&mut self, _timeout: Duration) -> Result<String, EarError> {
            self.answers.pop_front().ok_or(EarError::Timeout { secs: 1 })
        }

        fn kill(&mut self) {}
    }

    const READY: &str = r#"{"type":"ready","protocol":4,"version":"0.11.4"}"#;

    /// An ear with a worker already answering `answers`, no process and no disk.
    fn ear_with_answers(answers: &[&str]) -> (LocalEar, Arc<StdMutex<Vec<String>>>) {
        let written = Arc::new(StdMutex::new(Vec::new()));
        let ear = LocalEar::with_factory(
            DictationSettings::resolve_with_for_tests(&DictationBase::default()),
            Box::new(|_, _, _| Err(EarError::NoCapture)),
        );
        *ear.worker.lock().unwrap() = Some(Box::new(FakeWorker::with(answers, Arc::clone(&written))));
        (ear, written)
    }

    /// The protocol, as speech.cpp documents it: a chunk, the transcribe line,
    /// and the text in `end`, trimmed.
    #[test]
    fn a_phrase_is_a_chunk_then_a_transcribe_and_the_text_comes_from_end() {
        let (ear, written) = ear_with_answers(&[
            r#"{"type":"end","id":"p0","text":" hola mundo ","stop":"complete"}"#,
        ]);
        let text = ear
            .transcribe(&vec![0i16; 320], &mut |_| {})
            .expect("text");
        assert_eq!(text, "hola mundo", "trimmed");

        let lines = written.lock().unwrap().clone();
        let chunk: Value = serde_json::from_str(&lines[0]).expect("a JSON chunk");
        assert_eq!(chunk["type"], "chunk");
        assert_eq!(chunk["id"], "p0");
        assert_eq!(chunk["seq"], 0);
        let pcm = base64::engine::general_purpose::STANDARD
            .decode(chunk["pcm"].as_str().unwrap())
            .expect("base64");
        assert_eq!(pcm.len(), 640, "320 samples of 16 bits");
        let request: Value = serde_json::from_str(&lines[1]).expect("a JSON request");
        assert_eq!(request["type"], "transcribe");
        assert_eq!(request["id"], "p0");
        assert_eq!(request["sample_rate"], 16000);
    }

    /// 16-bit little endian, which is what the protocol says `pcm` is.
    #[test]
    fn the_pcm_goes_as_sixteen_bit_little_endian() {
        let (ear, written) = ear_with_answers(&[
            r#"{"type":"end","id":"p0","text":"uno","stop":"complete"}"#,
        ]);
        let _ = ear.transcribe(&[1000i16, -2, 32767], &mut |_| {});
        let lines = written.lock().unwrap().clone();
        let chunk: Value = serde_json::from_str(&lines[0]).unwrap();
        let pcm = base64::engine::general_purpose::STANDARD
            .decode(chunk["pcm"].as_str().unwrap())
            .unwrap();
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

    /// The handshake reads `ready` and refuses a `fatal` with its words.
    #[test]
    fn the_handshake_takes_ready_and_refuses_fatal() {
        let (ear, _written) = ear_with_answers(&[READY]);
        let mut worker: Box<dyn WorkerIo> = Box::new(FakeWorker::with(&[READY], Arc::new(StdMutex::new(Vec::new()))));
        assert_eq!(ear.handshake(&mut worker), Ok(()));

        let mut refusing: Box<dyn WorkerIo> = Box::new(FakeWorker::with(
            &[r#"{"type":"fatal","error":{"code":"model_file","option":null,"message":"cannot load"}}"#],
            Arc::new(StdMutex::new(Vec::new())),
        ));
        assert_eq!(
            ear.handshake(&mut refusing),
            Err(EarError::Refused {
                message: "model_file: cannot load".to_string()
            })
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
}

#[cfg(test)]
mod close_tests {
    use super::*;
    use crate::dictation::config::{DictationBase, DictationSettings};
    use std::sync::Mutex as StdMutex;

    struct Silent {
        killed: Arc<StdMutex<bool>>,
    }

    impl WorkerIo for Silent {
        fn write_line(&mut self, _line: &str) -> Result<(), EarError> {
            Ok(())
        }

        fn read_line(&mut self, _timeout: Duration) -> Result<String, EarError> {
            Err(EarError::Timeout { secs: 1 })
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
            Box::new(|_, _, _| Ok(Box::new(Silent { killed: Arc::new(StdMutex::new(false)) }) as Box<dyn WorkerIo>)),
        );
        *ear.worker.lock().unwrap() = Some(Box::new(Silent {
            killed: Arc::clone(&killed),
        }));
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
    /// BLAZER_DICTATION_TEST_WAV=/ruta/a/una/frase.wav \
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
