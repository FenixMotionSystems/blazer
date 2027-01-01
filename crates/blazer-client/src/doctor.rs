//! `blazer doctor` — the facts a bug report needs, gathered for you.
//!
//! Added alongside `version` rather than after it, because the two are asked
//! for together: "what version are you on and how is it set up" is one
//! question wearing two hats, and the second half is the half people get wrong
//! when they answer by hand.
//!
//! NOTHING here prints a secret. Credentials are reported as present or
//! absent and counted by provider name; the values never leave the file. A
//! diagnostic people are expected to paste into a public issue has to be safe
//! to paste into a public issue.

use blazer_common::lang::pick;
use blazer_common::tx;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::cli::Paint;

/// One line of the report.
struct Check {
    label: String,
    value: String,
    state: State,
}

enum State {
    Good,
    Warn,
    Plain,
}

impl Check {
    fn good(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_string(),
            value: value.into(),
            state: State::Good,
        }
    }

    fn warn(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_string(),
            value: value.into(),
            state: State::Warn,
        }
    }

    fn plain(label: &str, value: impl Into<String>) -> Self {
        Self {
            label: label.to_string(),
            value: value.into(),
            state: State::Plain,
        }
    }

    fn render(&self, paint: &Paint) -> String {
        let mark = match self.state {
            State::Good => paint.good("✓"),
            State::Warn => paint.warn("!"),
            State::Plain => paint.dim("·"),
        };
        format!("{} {:<14} {}", mark, paint.dim(&self.label), self.value)
    }
}

fn blazer_dir() -> Option<PathBuf> {
    Some(blazer_core::blazer_dir())
}

/// How many providers have a stored credential, without reading any of them.
///
/// The file is `{"namespaces": {<namespace>: {<provider>: …}}}`. The wrapper is
/// easy to miss — the first version of this function read the top level as the
/// namespace map and duly reported "3 — server, shared, tui", which are the
/// namespaces, presented as though they were the providers. Running `doctor`
/// once is what caught it, which is the argument for running a diagnostic
/// against real data before believing it.
///
/// A file without the wrapper is read as the bare map, so an older layout
/// still reports something true rather than nothing.
///
/// We count the leaves and name the providers: enough to answer "did my key
/// get saved?", and safe in a screenshot.
fn credential_summary(path: &Path) -> Check {
    if !path.exists() {
        return Check::plain(pick("credentials", "credenciales"), pick("none saved yet", "ninguna guardada todavía"));
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Check::warn(
            pick("credentials", "credenciales"),
            tx!("{} cannot be read", "{} no se puede leer", path.display()),
        );
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Check::warn(pick("credentials", "credenciales"), pick("the file exists but is not valid JSON", "el fichero existe pero no es JSON válido"));
    };

    let namespaces = parsed.get("namespaces").unwrap_or(&parsed);
    let mut providers: Vec<String> = Vec::new();
    if let Some(namespaces) = namespaces.as_object() {
        for namespace in namespaces.values() {
            if let Some(entries) = namespace.as_object() {
                for name in entries.keys() {
                    if !providers.contains(name) {
                        providers.push(name.clone());
                    }
                }
            }
        }
    }
    providers.sort();

    if providers.is_empty() {
        Check::plain(pick("credentials", "credenciales"), pick("the file exists but is empty", "el fichero existe pero está vacío"))
    } else {
        Check::good(
            pick("credentials", "credenciales"),
            format!("{} — {}", providers.len(), providers.join(", ")),
        )
    }
}

fn log_summary(path: &Path) -> Check {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let megabytes = meta.len() as f64 / (1024.0 * 1024.0);
            let value = format!("{} ({megabytes:.1} MB)", path.display());
            if megabytes > 50.0 {
                Check::warn(pick("log", "registro"), value)
            } else {
                Check::plain(pick("log", "registro"), value)
            }
        }
        Err(_) => Check::plain(pick("log", "registro"), pick("nothing written yet", "todavía no se ha escrito nada")),
    }
}

fn workspace_summary(dir: &Path) -> Check {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Check::plain("workspaces", pick("none yet", "ninguno todavía"));
    };
    let count = entries.filter_map(Result::ok).count();
    Check::plain("workspaces", tx!("{count} in {}", "{count} en {}", dir.display()))
}

/// The local ear of the dictation, and the microphone: the two pieces that are
/// installed by hand and the two a person asks about when the key does nothing.
///
/// It reads `[dictation]` through the same door the TUI uses
/// (`app_dictation::dictation_base_from_config_file`), so the file the person
/// wrote is what is being checked. `plain` when it is absent, like every other
/// optional piece: not having a microphone installed is not an alarm.
fn dictation_summary() -> Vec<Check> {
    use crate::dictation::EarName;
    let lang = crate::tui::i18n::current_lang();
    let settings = crate::dictation::config::DictationSettings::resolve(
        &crate::tui::app_dictation::dictation_base_from_config_file(),
    );
    // The ear that is chosen, not always the local one: a report about the
    // Parakeet when the person dictated with the API would be a lie by omission.
    let ear_check = match settings.ear {
        EarName::Api => match settings.resolved_api_key() {
            Some(_) => Check::good(
                pick("dictation", "dictado"),
                tx!("ready — api ear ({})", "listo — oído api ({})", settings.api_model),
            ),
            None => Check::plain(
                pick("dictation", "dictado"),
                tx!("api ear without a key: set {} in the environment or api_key in [dictation]", "oído api sin clave: pon {} en el entorno o api_key en [dictation]",
                    settings.api_key_env
                ),
            ),
        },
        EarName::Server => Check::plain(
            pick("dictation", "dictado"),
            pick("server ear: chosen inside a session in server mode (/dictation server)", "oído del servidor: se elige en una sesión en modo servidor (/dictation server)"),
        ),
        EarName::Local => {
            let ear = crate::dictation::local_ear::LocalEar::new(settings.clone());
            let readiness = {
                use crate::dictation::Ear as _;
                ear.ready()
            };
            match readiness {
                Ok(()) => {
                    Check::good(pick("dictation", "dictado"), tx!("ready — local ear ({})", "listo — oído local ({})", settings.device))
                }
                Err(error) => {
                    let why = crate::tui::app_dictation::reason_text(
                        &lang,
                        &crate::dictation::StopReason::Ear(error),
                    );
                    Check::plain(pick("dictation", "dictado"), why)
                }
            }
        }
    };
    let (speech, model) = settings.where_looked_for();
    let microphone = {
        use crate::dictation::microphone::AudioSource as _;
        match crate::dictation::microphone::Microphone::open(None) {
            Ok(mut microphone) => {
                microphone.close();
                Check::plain(pick("microphone", "micrófono"), pick("ready", "listo"))
            }
            Err(detail) => Check::plain(pick("microphone", "micrófono"), detail),
        }
    };
    vec![
        ear_check,
        microphone,
        Check::plain("speech", speech),
        Check::plain("parakeet", model),
    ]
}

/// Run the report.
pub async fn run() -> Result<()> {
    let paint = Paint::new();
    let mut checks: Vec<Check> = Vec::new();

    checks.push(Check::good(pick("version", "versión"), crate::cli::version_number()));
    if let Some(sha) = option_env!("BLAZER_GIT_SHA") {
        checks.push(Check::plain("commit", sha));
    }
    checks.push(Check::plain(
        pick("platform", "plataforma"),
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    ));

    match std::env::current_exe() {
        Ok(path) => checks.push(Check::good(pick("binary", "binario"), path.display().to_string())),
        Err(error) => checks.push(Check::warn(pick("binary", "binario"), error.to_string())),
    }

    match blazer_dir() {
        Some(dir) if dir.is_dir() => {
            checks.push(Check::good(pick("folder", "carpeta"), dir.display().to_string()));
            checks.push(credential_summary(&dir.join("auth.json")));
            checks.push(log_summary(&dir.join("tui.log")));
            checks.push(workspace_summary(&dir.join("workspaces")));
        }
        Some(dir) => checks.push(Check::plain(
            pick("folder", "carpeta"),
            tx!("{} — will be created at the first start", "{} — se creará al primer arranque", dir.display()),
        )),
        None => checks.push(Check::warn(
            pick("folder", "carpeta"),
            pick("your home folder was not found", "no encuentro tu directorio personal"),
        )),
    }

    checks.push(Check::plain("terminal", terminal_description()));
    // The two pieces of dictation, after the terminal: the ear's binary and
    // model, and whether there is a device to listen with.
    checks.extend(dictation_summary());

    println!("{}", crate::cli::banner(&paint));
    for check in &checks {
        println!("  {}", check.render(&paint));
    }

    // The update check goes last and on its own, because it is the only line
    // that needs the network and the only one that can hang.
    println!();
    match crate::update::check(crate::cli::version_number()).await {
        crate::update::UpdateStatus::UpToDate { .. } => {
            println!("{}", tx!("  {} {:<14} up to date", "  {} {:<14} al día", paint.good("✓"), paint.dim(pick("version", "versión"))));
        }
        crate::update::UpdateStatus::Available(release) => {
            println!(
                "{}", tx!("  {} {:<14} {} is available", "  {} {:<14} hay una {} disponible",
                paint.warn("!"),
                paint.dim(pick("version", "versión")),
                release.version
            ));
        }
        crate::update::UpdateStatus::Unknown { reason } => {
            println!(
                "  {} {:<14} {}",
                paint.dim("·"),
                paint.dim(pick("version", "versión")),
                reason
            );
        }
    }
    println!();

    Ok(())
}

/// What the terminal says it is.
///
/// `TERM` and `COLORTERM` explain most rendering complaints on their own — a
/// missing `COLORTERM` is why somebody's themes look flat, and it is the first
/// thing to ask for and the last thing anyone thinks to include.
fn terminal_description() -> String {
    let term = std::env::var("TERM").unwrap_or_else(|_| tx!("(no TERM)", "(sin TERM)"));
    match std::env::var("COLORTERM") {
        Ok(colour) if !colour.is_empty() => format!("{term} · {colour}"),
        _ => tx!("{term} · no COLORTERM (limited colours)", "{term} · sin COLORTERM (colores limitados)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        blazer_common::machine_guard::unique_temp_dir(&format!("blazer-doctor-{name}"))
    }

    #[test]
    fn a_missing_credential_file_is_not_an_alarm() {
        let check = credential_summary(Path::new("/no/existe/auth.json"));
        assert!(matches!(check.state, State::Plain));
    }

    #[test]
    fn the_namespaces_wrapper_is_seen_through_to_the_providers() {
        // The shape a real auth.json has. Reading the top level instead of
        // descending reports the namespace names as if they were providers,
        // which is exactly what the first version of this did.
        let dir = scratch("wrapped");
        let path = dir.join("auth.json");
        std::fs::write(
            &path,
            r#"{"namespaces":{"tui":{"chatgpt":{"k":"v"},"minimax":{"k":"v"}},"server":{"minimax":{"k":"v"}}}}"#,
        )
        .unwrap();

        let check = credential_summary(&path);

        assert!(check.value.contains("chatgpt"), "{}", check.value);
        assert!(check.value.contains("minimax"), "{}", check.value);
        assert!(
            !check.value.contains("tui") && !check.value.contains("server"),
            "namespaces are not providers: {}",
            check.value
        );
        assert!(check.value.starts_with('2'), "{}", check.value);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn credentials_are_counted_and_named_but_never_printed() {
        let dir = scratch("secrets");
        let path = dir.join("auth.json");
        std::fs::write(
            &path,
            r#"{"default":{"openai":"sk-SUPERSECRETO","anthropic":"sk-OTRO"}}"#,
        )
        .unwrap();

        let check = credential_summary(&path);

        assert!(check.value.contains("openai"), "{}", check.value);
        assert!(check.value.contains("anthropic"), "{}", check.value);
        assert!(check.value.starts_with('2'), "{}", check.value);
        assert!(
            !check.value.contains("SUPERSECRETO") && !check.value.contains("sk-"),
            "a doctor report is meant to be pasted in public: {}",
            check.value
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_same_provider_in_two_namespaces_is_counted_once() {
        let dir = scratch("dupes");
        let path = dir.join("auth.json");
        std::fs::write(
            &path,
            r#"{"a":{"openai":"x"},"b":{"openai":"y","groq":"z"}}"#,
        )
        .unwrap();

        let check = credential_summary(&path);

        assert!(check.value.starts_with('2'), "{}", check.value);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_corrupt_credential_file_is_reported_rather_than_ignored() {
        let dir = scratch("corrupt");
        let path = dir.join("auth.json");
        std::fs::write(&path, "{esto no es json").unwrap();

        let check = credential_summary(&path);

        assert!(matches!(check.state, State::Warn));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_terminal_line_survives_a_bare_environment() {
        // Never panics and never returns empty, whatever the environment is:
        // this line exists for the people whose environment is broken.
        assert!(!terminal_description().is_empty());
    }
}
