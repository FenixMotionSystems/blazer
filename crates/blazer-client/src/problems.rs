//! What went wrong, kept in a form that can be handed to a stranger.
//!
//! `tui.log` is for the person who owns the machine: it has paths, session
//! names and pieces of what the model said. Nobody should have to clean ten
//! megabytes of that before opening an issue, and nobody should have to trust a
//! filter to have cleaned it for them.
//!
//! So this does not filter the log. It writes a second, much smaller record
//! whose entries are built ONLY from things the program itself is made of: the
//! source line a warning came from, its module, a failure category out of a
//! fixed list, and a counter. The text of a message is never stored, because
//! text is where a path, a key or a sentence of a conversation travels.
//!
//! One entry per place, with how many times and when: a warning that repeats a
//! thousand times is one line that says 1000.
//!
//! It also answers the question a log cannot: "it does not start". Each start
//! holds a small marker naming the step it is on, and lets go of it when the
//! first frame is on screen. A marker left behind by a dead process is a start
//! that never finished, whatever killed it — an illegal instruction included.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

const FILE: &str = "problems.json";
const MARKER_PREFIX: &str = "starting-";
/// Enough for every distinct place that can fail in a bad week, and a file that
/// still fits in an issue.
const MAX_ENTRIES: usize = 100;

/// One place where something went wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub count: u64,
    /// Days, not instants: enough to tell "since the update" from "always".
    pub first: String,
    pub last: String,
    /// The build that saw it last. A line number means nothing without it.
    pub version: String,
}

pub type Problems = BTreeMap<String, Problem>;

fn build_id() -> String {
    match option_env!("BLAZER_GIT_SHA") {
        Some(sha) => format!("{} ({sha})", crate::cli::version_number()),
        None => crate::cli::version_number().to_string(),
    }
}

fn today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

pub fn load(dir: &Path) -> Problems {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(dir: &Path, problems: &Problems) {
    let Ok(text) = serde_json::to_string_pretty(problems) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    // Beside it and renamed: a process that dies here leaves the previous file.
    let staged = dir.join(format!(".{FILE}.{}", std::process::id()));
    if std::fs::write(&staged, text).is_ok() && std::fs::rename(&staged, dir.join(FILE)).is_err() {
        let _ = std::fs::remove_file(&staged);
    }
}

fn add(dir: &Path, key: &str, times: u64) {
    let mut problems = load(dir);
    let day = today();
    let entry = problems.entry(key.to_string()).or_insert_with(|| Problem {
        count: 0,
        first: day.clone(),
        last: day.clone(),
        version: build_id(),
    });
    entry.count = entry.count.saturating_add(times);
    entry.last = day;
    entry.version = build_id();
    while problems.len() > MAX_ENTRIES {
        let Some(oldest) = problems
            .iter()
            .filter(|(other, _)| other.as_str() != key)
            .min_by(|a, b| a.1.last.cmp(&b.1.last))
            .map(|(other, _)| other.clone())
        else {
            break;
        };
        problems.remove(&oldest);
    }
    save(dir, &problems);
}

/// Counts in memory and touches the disk on the 1st, 2nd, 4th, 8th… time, so a
/// warning inside a loop costs a handful of writes and not one per turn of it.
struct Recorder {
    dir: PathBuf,
    /// For each key: how many times seen, and how many of those are not saved.
    seen: Mutex<BTreeMap<String, (u64, u64)>>,
}

impl Recorder {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            seen: Mutex::new(BTreeMap::new()),
        }
    }

    fn record(&self, key: String) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let entry = seen.entry(key.clone()).or_default();
        entry.0 += 1;
        entry.1 += 1;
        if entry.0.is_power_of_two() {
            let times = std::mem::take(&mut entry.1);
            add(&self.dir, &key, times);
        }
    }

    fn flush(&self) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        for (key, (_, unsaved)) in seen.iter_mut() {
            if *unsaved > 0 {
                add(&self.dir, key, std::mem::take(unsaved));
            }
        }
    }
}

static RECORDER: OnceLock<Recorder> = OnceLock::new();

/// Save what is only counted so far. Called on the way out.
pub fn flush() {
    if let Some(recorder) = RECORDER.get() {
        recorder.flush();
    }
}

/// A source path as the repository names it.
///
/// `file!()` is absolute for a dependency, and then it starts with the home of
/// whoever built the binary.
fn source_path(file: &str) -> String {
    let file = file.replace('\\', "/");
    if let Some(at) = file.find("/registry/src/") {
        let rest = &file[at + "/registry/src/".len()..];
        return rest.split_once('/').map_or(rest, |(_, tail)| tail).to_string();
    }
    if let Some(at) = file.find("crates/blazer-") {
        return file[at..].to_string();
    }
    if let Some(at) = file.find("/library/") {
        return file[at + 1..].to_string();
    }
    file.rsplit('/').next().unwrap_or("unknown").to_string()
}

/// The family of a panic, never its text.
///
/// The standard library quotes the value that broke — slicing a string in the
/// middle of a letter prints the string — so the message itself stays in
/// `tui.log` and this keeps which of the known failures it was.
fn panic_family(message: &str) -> &'static str {
    const FAMILIES: &[(&str, &str)] = &[
        ("index out of bounds", "index out of bounds"),
        ("byte index", "text cut inside a character"),
        ("is not a char boundary", "text cut inside a character"),
        ("out of range for slice", "slice out of range"),
        ("range end index", "slice out of range"),
        ("range start index", "slice out of range"),
        ("Option::unwrap()", "missing value"),
        ("Result::unwrap()", "unexpected error"),
        ("attempt to", "arithmetic"),
        ("already borrowed", "double borrow"),
        ("already mutably borrowed", "double borrow"),
        ("cannot access key", "unexpected JSON"),
        ("assertion", "assertion"),
        ("unreachable code", "unreachable code"),
    ];
    FAMILIES
        .iter()
        .find(|(needle, _)| message.contains(needle))
        .map_or("other", |(_, family)| family)
}

/// Called from the panic hook: must not panic and must not log.
pub fn record_panic(file: &str, line: u32, message: &str) {
    if let Some(recorder) = RECORDER.get() {
        recorder.record(format!(
            "PANIC {}:{line} [{}]",
            source_path(file),
            panic_family(message)
        ));
    }
}

/// The interface ended with an error. Only its category and the system's own
/// error number are kept.
pub fn record_exit(error: &anyhow::Error) {
    if let Some(recorder) = RECORDER.get() {
        recorder.record(exit_key(error));
    }
}

fn exit_key(error: &anyhow::Error) -> String {
    let io = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>());
    match io {
        Some(io) => match io.raw_os_error() {
            Some(code) => format!("EXIT system error {:?} (code {code})", io.kind()),
            None => format!("EXIT system error {:?}", io.kind()),
        },
        None => "EXIT with an error".to_string(),
    }
}

// ---- the tracing layer ------------------------------------------------------

/// Records WHERE every warning and error of Blazer's own code was raised. It
/// never visits the fields of an event, which is where its text lives.
pub struct ProblemLayer;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ProblemLayer {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let Some(recorder) = RECORDER.get() else {
            return;
        };
        if let Some(key) = event_key(event.metadata()) {
            recorder.record(key);
        }
    }
}

fn event_key(meta: &tracing::Metadata<'_>) -> Option<String> {
    let level = *meta.level();
    if level != tracing::Level::ERROR && level != tracing::Level::WARN {
        return None;
    }
    // Only Blazer's own files: their paths are in the public repository. A
    // panic is counted by the hook, with its real place.
    let file = meta.file().map(source_path)?;
    if !file.starts_with("crates/blazer-") || meta.target() == "blazer::panic" {
        return None;
    }
    Some(format!("{level} {file}:{}", meta.line().unwrap_or(0)))
}

// ---- starts that never finish -----------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Terminal,
    Keyboard,
    Interface,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Terminal => "preparing the terminal",
            Step::Keyboard => "asking the terminal what it supports",
            Step::Interface => "before the first frame",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        [Step::Terminal, Step::Keyboard, Step::Interface]
            .into_iter()
            .find(|step| step.name() == name.trim())
    }
}

/// The marker of this start. The lock is what says "still alive": the system
/// drops it with the process however the process ends, so no PID has to be
/// trusted.
struct Marker {
    path: PathBuf,
    file: File,
}

impl Marker {
    fn create(dir: &Path) -> Option<Self> {
        std::fs::create_dir_all(dir).ok()?;
        let path = dir.join(format!("{MARKER_PREFIX}{}", std::process::id()));
        let file = File::create(&path).ok()?;
        file.try_lock().ok()?;
        Some(Self { path, file })
    }

    fn write(&mut self, step: Step) {
        let _ = self.file.set_len(0);
        let _ = self.file.seek(SeekFrom::Start(0));
        let _ = self.file.write_all(step.name().as_bytes());
    }

    fn finish(self) {
        drop(self.file);
        let _ = std::fs::remove_file(self.path);
    }
}

static MARKER: Mutex<Option<Marker>> = Mutex::new(None);

/// Turn the markers of dead processes into problems. Safe beside a Blazer that
/// is starting right now: its marker is locked and is left alone.
pub fn collect_unfinished_starts(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(MARKER_PREFIX)
        {
            continue;
        }
        let path = entry.path();
        let Ok(file) = File::options().read(true).write(true).open(&path) else {
            continue;
        };
        if file.try_lock().is_err() {
            continue;
        }
        let step = std::io::read_to_string(&file)
            .ok()
            .and_then(|text| Step::from_name(&text))
            .map_or("at the very beginning", Step::name);
        add(dir, &format!("START never finished: {step}"), 1);
        drop(file);
        let _ = std::fs::remove_file(&path);
    }
}

/// Begin recording for this process, which is about to open the interface.
pub fn begin(dir: PathBuf) {
    collect_unfinished_starts(&dir);
    if let Some(marker) = Marker::create(&dir) {
        *MARKER.lock().unwrap_or_else(|e| e.into_inner()) = Some(marker);
    }
    let _ = RECORDER.set(Recorder::new(dir));
    step(Step::Terminal);
}

pub fn step(step: Step) {
    if let Some(marker) = MARKER.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        marker.write(step);
    }
}

/// The first frame is on screen: this start worked.
pub fn started() {
    let marker = MARKER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(marker) = marker {
        marker.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thousand_repeats_are_one_line_with_a_counter() {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::new(dir.path().to_path_buf());
        for _ in 0..1000 {
            recorder.record("WARN crates/blazer-core/src/a.rs:1".into());
        }
        recorder.flush();
        recorder.flush();

        let problems = load(dir.path());
        assert_eq!(problems.len(), 1);
        assert_eq!(problems.values().next().unwrap().count, 1000);
    }

    #[test]
    fn two_runs_add_up_and_the_file_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            Recorder::new(dir.path().to_path_buf()).record("same".into());
        }
        assert_eq!(load(dir.path())["same"].count, 2);

        for n in 0..(MAX_ENTRIES + 20) {
            add(dir.path(), &format!("place {n}"), 1);
        }
        assert_eq!(load(dir.path()).len(), MAX_ENTRIES);
    }

    /// The promise of the whole module: an event carrying a key, a path and a
    /// sentence leaves only the place it came from.
    #[test]
    fn the_text_of_an_event_never_reaches_the_file() {
        use tracing_subscriber::prelude::*;
        let dir = tempfile::tempdir().unwrap();
        let _ = RECORDER.set(Recorder::new(dir.path().to_path_buf()));
        let recorder = RECORDER.get().unwrap();

        tracing::subscriber::with_default(
            tracing_subscriber::registry().with(ProblemLayer),
            || {
                tracing::warn!(key = "sk-secreto", "no pude abrir /home/alguien/diario.txt");
                tracing::info!("esto no es un problema");
            },
        );
        record_panic(
            "/home/alguien/.cargo/registry/src/index-abc/serde-1.0/src/de.rs",
            7,
            "byte index 3 is not a char boundary; it is inside 'ñ' of `mi diario`",
        );

        let keys: Vec<String> = recorder.seen.lock().unwrap().keys().cloned().collect();
        let all = keys.join("\n");
        assert!(all.contains("WARN crates/blazer-client/src/problems.rs:"), "{all}");
        assert!(
            all.contains("PANIC serde-1.0/src/de.rs:7 [text cut inside a character]"),
            "{all}"
        );
        for leak in ["secreto", "alguien", "diario", "INFO"] {
            assert!(!all.contains(leak), "{leak} leaked: {all}");
        }
    }

    #[test]
    fn a_source_path_never_keeps_the_home_of_who_built_it() {
        assert_eq!(
            source_path(r"C:\Users\ana\blazer\crates\blazer-core\src\a.rs"),
            "crates/blazer-core/src/a.rs"
        );
        assert_eq!(source_path("/rustc/abc/library/core/src/str.rs"), "library/core/src/str.rs");
        assert_eq!(source_path("/home/ana/otro/x.rs"), "x.rs");
    }

    #[test]
    fn a_start_that_died_is_reported_and_a_live_one_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut alive = Marker::create(dir.path()).unwrap();
        alive.write(Step::Keyboard);
        std::fs::write(dir.path().join("starting-dead"), Step::Interface.name()).unwrap();
        std::fs::write(dir.path().join("starting-odd"), "/home/ana/secreto").unwrap();

        collect_unfinished_starts(dir.path());

        let problems = load(dir.path());
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.contains_key("START never finished: before the first frame"));
        assert!(problems.contains_key("START never finished: at the very beginning"));
        assert!(alive.path.exists());

        let path = alive.path.clone();
        alive.finish();
        assert!(!path.exists());
        collect_unfinished_starts(dir.path());
        assert_eq!(load(dir.path()).len(), 2, "a start that worked is not a problem");
    }

    #[test]
    fn an_exit_keeps_the_system_code_and_not_the_sentence() {
        let io = std::io::Error::from_raw_os_error(6);
        let error = anyhow::Error::from(io).context("no pude abrir /home/ana/x");
        let key = exit_key(&error);
        assert!(key.contains("code 6"), "{key}");
        assert!(!key.contains("ana"), "{key}");
        assert_eq!(exit_key(&anyhow::anyhow!("clave sk-1")), "EXIT with an error");
    }
}
