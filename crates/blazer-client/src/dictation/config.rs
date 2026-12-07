//! Where the local ear's binary and model are, and which key turns dictation on.
//!
//! Two readers, one answer: `[dictation]` in `client.toml` (the TUI reads the
//! file through the one reader it already has and hands the plain fields over in
//! [`DictationBase`]) and the `BLAZER_*` variables below, which win over the file
//! the way `BLAZER_FFMPEG_BIN` wins for ffmpeg.
//!
//! No path of this machine is written in the code: the default model is under
//! `$BLAZER_HOME/dictation/`, the binary is the `speech` on `PATH` or
//! `$BLAZER_HOME/dictation/speech`, and everything can be pointed somewhere else
//! from the file or the environment. When a path is wrong, [`super::Ear::ready`]
//! names the file that is missing.

use std::path::PathBuf;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::EarName;

/// The key that turns dictation on and off.
///
/// `Ctrl+Space` is the one the design chose and the one most terminals send; on
/// Linux IBus often keeps the chord for changing input method, so `Alt+M` is the
/// alternative and the file can pick it. Both are here and nothing else is: a
/// key the person cannot type in their terminal is not a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DictationKey {
    CtrlSpace,
    AltM,
}

impl DictationKey {
    /// The word `client.toml` and `BLAZER_DICTATION_KEY` take.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::CtrlSpace => "ctrl+space",
            Self::AltM => "alt+m",
        }
    }

    /// How the footer names it.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::CtrlSpace => "Ctrl+Space",
            Self::AltM => "Alt+M",
        }
    }

    /// Reads a spelling from the file or the environment. Generous on purpose:
    /// `ctrl+space`, `ctrl-space`, `control space` and `ctrl+space` all mean the
    /// same thing to a person, and a typo here would take dictation away.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        let normalised = word
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '-', '_'], "+");
        match normalised.as_str() {
            "ctrl+space" | "control+space" | "c+space" => Some(Self::CtrlSpace),
            "alt+m" | "m" => Some(Self::AltM),
            _ => None,
        }
    }

    /// Whether this key event is the chord.
    ///
    /// `Ctrl+Space` arrives as a plain space with CONTROL, which is what both the
    /// legacy NUL byte and the kitty protocol's `CSI 32;5u` become. `Alt+M`
    /// accepts either case: the shift in `Alt+M` is not what the person means.
    pub(crate) fn matches(self, key: &KeyEvent) -> bool {
        match self {
            Self::CtrlSpace => {
                matches!(key.code, KeyCode::Char(' '))
                    && key.modifiers.contains(KeyModifiers::CONTROL)
            }
            Self::AltM => {
                matches!(key.code, KeyCode::Char('m' | 'M'))
                    && key.modifiers.contains(KeyModifiers::ALT)
                    && !key.modifiers.contains(KeyModifiers::CONTROL)
            }
        }
    }
}

/// What `[dictation]` in `client.toml` says, as plain fields: the dictation
/// module does not read TOML, and the TUI keeps its one reader.
#[derive(Clone, Debug, Default)]
pub(crate) struct DictationBase {
    /// `local`, `server` or `api`: which ear listens (lote 137).
    pub(crate) ear: Option<String>,
    /// The Voxtral model the api ear uses.
    pub(crate) api_model: Option<String>,
    /// Another host than Mistral's, for a proxy.
    pub(crate) api_base: Option<String>,
    /// The key itself, or the variable that holds it.
    pub(crate) api_key: Option<String>,
    pub(crate) api_key_env: Option<String>,
    pub(crate) key: Option<String>,
    pub(crate) speech: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) device: Option<String>,
    pub(crate) threshold: Option<f32>,
}

/// Everything the dictation needs to know before it starts.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DictationSettings {
    /// Which ear listens by default: the local one, the server's, or the
    /// provider's (lote 137; `/dictation local|server|api` changes it for good).
    pub(crate) ear: EarName,
    /// The Voxtral model: `voxtral-mini-transcribe-realtime-3` (partials) or
    /// `voxtral-mini-transcribe-3` (by file, cheaper, no partials).
    pub(crate) api_model: String,
    /// Where the provider is: `https://api.mistral.ai/v1` unless a proxy says
    /// otherwise.
    pub(crate) api_base: String,
    /// The key, when the file has it.
    pub(crate) api_key: Option<String>,
    /// The variable that holds the key when the file does not.
    pub(crate) api_key_env: String,
    /// The `speech` binary. `None` means "the one on `PATH`, or the one under
    /// `$BLAZER_HOME/dictation/`".
    pub(crate) speech: Option<PathBuf>,
    /// The model file: always a path, and the default lives under
    /// `$BLAZER_HOME/dictation/`.
    pub(crate) model: PathBuf,
    /// `gpu` (the default and the only one worth using), `cpu` or `auto`, which
    /// is speech.cpp's own word.
    pub(crate) device: String,
    /// Where a frame counts as voice, as a fraction of full scale.
    pub(crate) threshold: f32,
    /// The key that turns it on and off.
    pub(crate) key: DictationKey,
    /// How long one phrase may take in the ear before giving up.
    pub(crate) phrase_timeout: Duration,
    /// How long the worker process is kept alive after the last phrase. It is
    /// what makes the second dictation instant instead of a model load.
    pub(crate) idle_timeout: Duration,
    /// No word for this long stops the dictation, as Claude Code does at 60 s.
    pub(crate) silence_limit: Duration,
    /// The whole dictation stops here.
    pub(crate) total_limit: Duration,
}

impl Default for DictationSettings {
    fn default() -> Self {
        Self {
            ear: EarName::Local,
            api_model: "voxtral-mini-transcribe-realtime-3".to_string(),
            api_base: "https://api.mistral.ai/v1".to_string(),
            api_key: None,
            api_key_env: "MISTRAL_API_KEY".to_string(),
            speech: None,
            model: default_model_path(),
            device: "gpu".to_string(),
            threshold: 0.02,
            key: DictationKey::CtrlSpace,
            phrase_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(300),
            silence_limit: Duration::from_secs(60),
            total_limit: Duration::from_secs(600),
        }
    }
}

impl DictationSettings {
    /// Defaults, then `[dictation]`, then the environment. The environment wins
    /// because that is the escape hatch someone reaches for when the file is
    /// wrong or the file is not theirs.
    pub(crate) fn resolve(base: &DictationBase) -> Self {
        Self::resolve_with(base, &|name| std::env::var(name).ok())
    }

    /// The same, with the environment handed in: the tests read it without
    /// touching the process's own, which is where a real `BLAZER_SPEECH_BIN`
    /// would make a test say something else depending on who ran it.
    fn resolve_with(base: &DictationBase, env: &dyn Fn(&str) -> Option<String>) -> Self {
        let mut settings = Self::default();

        if let Some(ear) = base.ear.as_deref().and_then(EarName::from_word) {
            settings.ear = ear;
        }
        if let Some(model) = non_empty(&base.api_model) {
            settings.api_model = model;
        }
        if let Some(base_url) = non_empty(&base.api_base) {
            settings.api_base = base_url;
        }
        if let Some(key) = non_empty(&base.api_key) {
            settings.api_key = Some(key);
        }
        if let Some(name) = non_empty(&base.api_key_env) {
            settings.api_key_env = name;
        }
        if let Some(key) = base.key.as_deref().and_then(DictationKey::from_word) {
            settings.key = key;
        }
        if let Some(speech) = non_empty(&base.speech) {
            settings.speech = Some(PathBuf::from(speech));
        }
        if let Some(model) = non_empty(&base.model) {
            settings.model = PathBuf::from(model);
        }
        if let Some(device) = non_empty(&base.device) {
            settings.device = device;
        }
        if let Some(threshold) = base.threshold.filter(|value| *value > 0.0) {
            settings.threshold = threshold;
        }

        if let Some(ear) = non_empty(&env("BLAZER_DICTATION_EAR"))
            .as_deref()
            .and_then(EarName::from_word)
        {
            settings.ear = ear;
        }
        if let Some(model) = non_empty(&env("BLAZER_DICTATION_API_MODEL")) {
            settings.api_model = model;
        }
        if let Some(base_url) = non_empty(&env("BLAZER_DICTATION_API_BASE")) {
            settings.api_base = base_url;
        }
        if let Some(key) = non_empty(&env("BLAZER_DICTATION_API_KEY")) {
            settings.api_key = Some(key);
        }
        if let Some(key) = non_empty(&env("BLAZER_DICTATION_KEY"))
            .as_deref()
            .and_then(DictationKey::from_word)
        {
            settings.key = key;
        }
        if let Some(speech) = non_empty(&env("BLAZER_SPEECH_BIN")) {
            settings.speech = Some(PathBuf::from(speech));
        }
        if let Some(model) = non_empty(&env("BLAZER_PARAKEET_MODEL")) {
            settings.model = PathBuf::from(model);
        }
        if let Some(device) = non_empty(&env("BLAZER_DICTATION_DEVICE")) {
            settings.device = device;
        }
        if let Some(threshold) = non_empty(&env("BLAZER_DICTATION_THRESHOLD"))
            .and_then(|value| value.parse::<f32>().ok())
            .filter(|value| *value > 0.0)
        {
            settings.threshold = threshold;
        }

        settings
    }

    /// The key the api ear would use: the file's, the variable's, or the one a
    /// configured `mistral` provider carries in `providers.json` — which is
    /// where the person already put it when they added the model.
    ///
    /// `None` means "there is no key": the footer then names the variable, and
    /// nothing is sent anywhere.
    pub(crate) fn api_key(&self, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        if let Some(key) = non_empty(&self.api_key) {
            return Some(key);
        }
        if let Some(key) = non_empty(&env(&self.api_key_env)) {
            return Some(key);
        }
        if let Some(key) = non_empty(&env("MISTRAL_API_KEY")) {
            return Some(key);
        }
        mistral_key_from_providers()
    }

    /// The same, reading this process's environment.
    pub(crate) fn resolved_api_key(&self) -> Option<String> {
        self.api_key(&|name| std::env::var(name).ok())
    }

    /// The file that would be run, once the fallbacks are applied. It may not
    /// exist: this only answers "where would it be".
    pub(crate) fn speech_path(&self) -> Option<PathBuf> {
        if let Some(path) = &self.speech {
            return Some(path.clone());
        }
        if let Some(path) = find_in_path("speech") {
            return Some(path);
        }
        let bundled = dictation_dir().join(executable_name("speech"));
        bundled.is_file().then_some(bundled)
    }

    /// One line for `blazer doctor` and `/dictation doctor`: where each piece is
    /// looked for, so a person can see what to install.
    pub(crate) fn where_looked_for(&self) -> (String, String) {
        let speech = match self.speech_path() {
            Some(path) => path.display().to_string(),
            None => format!("`speech` on PATH, or {}", dictation_dir().join(executable_name("speech")).display()),
        };
        (speech, self.model.display().to_string())
    }
}

#[cfg(test)]
impl DictationSettings {
    /// The defaults, with no file and no environment: a test that reads the
    /// process's own environment says something else depending on who runs it.
    pub(crate) fn resolve_with_for_tests(base: &DictationBase) -> Self {
        Self::resolve_with(base, &|_| None)
    }
}

/// `$BLAZER_HOME/dictation`, where the binary and the model go unless the file
/// says otherwise.
pub(crate) fn dictation_dir() -> PathBuf {
    blazer_core::blazer_dir().join("dictation")
}

fn default_model_path() -> PathBuf {
    dictation_dir().join("parakeet.gguf")
}

fn non_empty(value: &Option<String>) -> Option<String> {
    let value = value.as_deref()?.trim();
    (!value.is_empty()).then(|| value.to_string())
}

#[cfg(windows)]
fn executable_name(name: &str) -> String {
    format!("{name}.exe")
}

#[cfg(not(windows))]
fn executable_name(name: &str) -> String {
    name.to_string()
}

/// The key of a `mistral` provider in `providers.json`, when there is one: the
/// person may have added Mistral as a provider and expect dictation to use the
/// key they already typed. Read through the same store the picker writes.
fn mistral_key_from_providers() -> Option<String> {
    let path = blazer_common::llm::writable_providers_path()?;
    blazer_common::providers_store::load_at(&path)
        .into_iter()
        .find(|entry| {
            entry.id.to_ascii_lowercase().contains("mistral")
                || entry
                    .api_key_env
                    .as_deref()
                    .is_some_and(|name| name == "MISTRAL_API_KEY")
        })
        .and_then(|entry| {
            entry
                .api_key
                .filter(|key| !key.trim().is_empty())
                .or_else(|| entry.api_key_env.as_deref().and_then(|name| std::env::var(name).ok()))
        })
}

/// The first `name` on `PATH`, with the extensions Windows needs. Same shape as
/// `blazer_extras::youtube::find_in_path`, which is where the ffmpeg lookup
/// lives; this one is not exported from there and a dictation binary is not a
/// media tool, so the ten lines are repeated rather than the dependency taken.
pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(executable_name(name));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_model_lives_under_the_blazer_home() {
        let settings = DictationSettings::default();
        assert!(
            settings.model.ends_with("dictation/parakeet.gguf"),
            "got {}",
            settings.model.display()
        );
        assert!(
            settings.model.starts_with(blazer_core::blazer_dir()),
            "nothing of this machine is written in the code: {}",
            settings.model.display()
        );
    }

    /// A file, and an environment that says something else: the environment wins.
    #[test]
    fn the_file_says_where_and_the_environment_wins_over_it() {
        let base = DictationBase {
            speech: Some("/from/the/file/speech".to_string()),
            model: Some("/from/the/file/parakeet.gguf".to_string()),
            ..Default::default()
        };
        let settings = DictationSettings::resolve_with(&base, &|_| None);
        assert_eq!(
            settings.speech.as_deref(),
            Some(std::path::Path::new("/from/the/file/speech"))
        );
        assert_eq!(settings.model, PathBuf::from("/from/the/file/parakeet.gguf"));

        let env = |name: &str| match name {
            "BLAZER_SPEECH_BIN" => Some("/from/the/environment/speech".to_string()),
            _ => None,
        };
        let settings = DictationSettings::resolve_with(&base, &env);
        assert_eq!(
            settings.speech.as_deref(),
            Some(std::path::Path::new("/from/the/environment/speech")),
            "the environment is the escape hatch"
        );
        assert_eq!(
            settings.model,
            PathBuf::from("/from/the/file/parakeet.gguf"),
            "what the environment does not set stays as the file said"
        );
    }

    #[test]
    fn an_empty_key_in_the_file_does_not_take_the_default_away() {
        let base = DictationBase {
            speech: Some("   ".to_string()),
            key: Some("".to_string()),
            ..Default::default()
        };
        let settings = DictationSettings::resolve_with(&base, &|_| None);
        assert!(settings.speech.is_none(), "blank means unset");
        assert_eq!(settings.key, DictationKey::CtrlSpace);
    }

    #[test]
    fn the_two_keys_are_the_two_the_design_named() {
        assert_eq!(DictationKey::from_word("Ctrl+Space"), Some(DictationKey::CtrlSpace));
        assert_eq!(DictationKey::from_word("control space"), Some(DictationKey::CtrlSpace));
        assert_eq!(DictationKey::from_word("alt+m"), Some(DictationKey::AltM));
        assert_eq!(DictationKey::from_word("alt-m"), Some(DictationKey::AltM));
        assert_eq!(DictationKey::from_word("f9"), None);
        assert_eq!(DictationKey::CtrlSpace.word(), "ctrl+space");
        assert_eq!(DictationKey::AltM.word(), "alt+m");
        assert_eq!(DictationKey::CtrlSpace.label(), "Ctrl+Space");
    }

    #[test]
    fn ctrl_space_is_a_space_with_control_and_alt_m_is_an_m_with_alt() {
        use crossterm::event::KeyEvent;
        let ctrl_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL);
        let alt_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT);
        let alt_shift_m = KeyEvent::new(KeyCode::Char('M'), KeyModifiers::ALT | KeyModifiers::SHIFT);
        let plain_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        let ctrl_m = KeyEvent::new(KeyCode::Char('m'), KeyModifiers::CONTROL);

        assert!(DictationKey::CtrlSpace.matches(&ctrl_space));
        assert!(!DictationKey::CtrlSpace.matches(&plain_space));
        assert!(DictationKey::AltM.matches(&alt_m));
        assert!(DictationKey::AltM.matches(&alt_shift_m), "the shift is not the point");
        assert!(!DictationKey::AltM.matches(&ctrl_m), "Ctrl+M is the mode picker");
        assert!(!DictationKey::AltM.matches(&plain_space));
    }

    #[test]
    fn a_blank_or_zero_threshold_in_the_file_keeps_the_default() {
        let base = DictationBase {
            threshold: Some(0.0),
            ..Default::default()
        };
        assert_eq!(
            DictationSettings::resolve_with(&base, &|_| None).threshold,
            DictationSettings::default().threshold
        );
        let base = DictationBase {
            threshold: Some(0.05),
            ..Default::default()
        };
        assert_eq!(
            DictationSettings::resolve_with(&base, &|_| None).threshold,
            0.05
        );
    }
}
