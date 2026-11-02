//! `/extras` (also `/conectores`, `/connectors`) lists Blazer's connectors and
//! switches one on or off in `~/.blazer/connectors.json`. The agents re-read
//! that file every turn, so the TUI only has to read and write it.

use super::App;
use crate::tui::i18n;
use blazer_common::connectors::{connector_by_id, ConnectorsConfig, CONNECTORS};
use std::path::Path;
use unic_langid::LanguageIdentifier;

impl App {
    pub(super) fn extras_command(&mut self, args: &str) -> String {
        let Some(path) = ConnectorsConfig::home_path() else {
            return i18n::t_simple(&self.lang, "extras-no-home").into_owned();
        };
        extras_command_on(&self.lang, &path, args).unwrap_or_else(|message| message)
    }
}

/// `args` is what follows the command word. Empty lists the connectors;
/// `<id> on|off` switches one. Both the text to show and the error to show
/// come back as `Ok` / `Err`, and the caller shows either one.
pub(super) fn extras_command_on(
    lang: &LanguageIdentifier,
    path: &Path,
    args: &str,
) -> Result<String, String> {
    let words: Vec<&str> = args.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok(list_text(lang, &ConnectorsConfig::load_from(path))),
        [id, action] => {
            let Some(connector) = connector_by_id(id) else {
                return Err(unknown_id_text(lang, id));
            };
            let Some(on) = parse_action(action) else {
                return Err(i18n::t_simple(lang, "extras-usage").into_owned());
            };
            let mut config = ConnectorsConfig::load_from(path);
            config.set_enabled(connector.id, on);
            config.save_to(path).map_err(|error| {
                i18n::t(
                    lang,
                    "extras-save-failed",
                    &[("path", &path.display()), ("error", &error)],
                )
                .into_owned()
            })?;
            let key = if on {
                "extras-enabled"
            } else {
                "extras-disabled"
            };
            Ok(i18n::t(lang, key, &[("name", &connector.name)]).into_owned())
        }
        _ => Err(i18n::t_simple(lang, "extras-usage").into_owned()),
    }
}

/// `Some(true)` for on, `Some(false)` for off, `None` for anything else.
fn parse_action(word: &str) -> Option<bool> {
    match word.to_lowercase().as_str() {
        "on" | "encender" | "enable" | "true" => Some(true),
        "off" | "apagar" | "disable" | "false" => Some(false),
        _ => None,
    }
}

fn list_text(lang: &LanguageIdentifier, config: &ConnectorsConfig) -> String {
    let mut lines = Vec::new();
    for connector in CONNECTORS {
        let (mark, state_key) = if config.is_enabled(connector.id) {
            ("●", "extras-state-on")
        } else {
            ("○", "extras-state-off")
        };
        let state = i18n::t_simple(lang, state_key).into_owned();
        lines.push(
            i18n::t(
                lang,
                "extras-line",
                &[
                    ("mark", &mark),
                    ("name", &connector.name),
                    ("id", &connector.id),
                    ("state", &state),
                ],
            )
            .into_owned(),
        );
        // The registry's description is English; the locale has the
        // person's language when a translation exists.
        let key = format!("extras-desc-{}", connector.id);
        let description = i18n::t_simple(lang, &key);
        let description = if description.starts_with("{missing") {
            connector.description.to_string()
        } else {
            description.into_owned()
        };
        lines.push(format!("  {description}"));
    }
    if !blazer_core::EXTRAS_COMPILED {
        lines.push(i18n::t_simple(lang, "extras-unavailable").into_owned());
    }
    lines.push(i18n::t_simple(lang, "extras-hint").into_owned());
    lines.join("\n")
}

fn unknown_id_text(lang: &LanguageIdentifier, id: &str) -> String {
    let ids: Vec<&str> = CONNECTORS.iter().map(|c| c.id).collect();
    i18n::t(
        lang,
        "extras-unknown-id",
        &[("id", &id), ("ids", &ids.join(", "))],
    )
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn es() -> LanguageIdentifier {
        "es".parse().unwrap()
    }

    #[test]
    fn list_shows_youtube_off_until_switched_on_then_on() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");

        let before = extras_command_on(&es(), &path, "").unwrap();
        assert!(before.contains("○ YouTube (youtube) — off"), "{before}");
        assert!(before.contains("/extras <id> on|off"), "{before}");
        assert!(
            before.contains("Busca vídeos"),
            "description in Spanish: {before}"
        );
        assert!(!path.exists(), "listing must not write the file");

        let message = extras_command_on(&es(), &path, "youtube on").unwrap();
        assert!(message.contains("YouTube encendido"), "{message}");
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));

        let after = extras_command_on(&es(), &path, "").unwrap();
        assert!(after.contains("● YouTube (youtube) — on"), "{after}");

        let message = extras_command_on(&es(), &path, "YouTube apagar").unwrap();
        assert!(message.contains("YouTube apagado"), "{message}");
        assert!(!ConnectorsConfig::load_from(&path).is_enabled("youtube"));
    }

    #[test]
    fn action_words_are_accepted_in_both_languages() {
        for word in ["on", "encender", "enable", "true", "ON"] {
            assert_eq!(parse_action(word), Some(true), "{word}");
        }
        for word in ["off", "apagar", "disable", "false"] {
            assert_eq!(parse_action(word), Some(false), "{word}");
        }
        assert_eq!(parse_action("quizas"), None);
    }

    #[test]
    fn unknown_id_errors_and_lists_the_valid_ids() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let error = extras_command_on(&es(), &path, "vimeo on").unwrap_err();
        assert!(error.contains("vimeo"), "{error}");
        assert!(error.contains("youtube"), "{error}");
        assert!(!path.exists(), "a bad id must not write the file");
    }

    #[test]
    fn bad_action_or_wrong_arity_is_a_usage_error() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        for args in ["youtube quizas", "youtube", "youtube on extra"] {
            let error = extras_command_on(&es(), &path, args).unwrap_err();
            assert!(error.contains("uso:"), "{args}: {error}");
        }
        assert!(!path.exists());
    }
}
