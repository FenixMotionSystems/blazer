//! The server's pieces, as this client sees them (design of 07-12,
//! `2026-12-07-servidor-por-piezas.md`, §5 step 2).
//!
//! A **piece** is a capacity of the server that turns itself on and off: the
//! sandboxed runner, the snippet runner, the native connectors. The server
//! asks each one's `/health` in the background and publishes the answer in
//! `/api/capabilities`; this module reads that answer, says it in the person's
//! language, and is what `/status` prints.
//!
//! Two rules:
//!
//! - **Direct mode has no pieces.** Nothing here is invented when the client
//!   talks to a provider instead of a server: the list is empty and `/status`
//!   says nothing.
//! - **A list that did not arrive is not "everything is down".** A server older
//!   than step 1 sends no `pieces` at all, and an answer nobody could read
//!   leaves the last one in place. An empty list is silence, never a verdict.
//!
//! Nothing here starts or stops anything: the restart is the server's business
//! (decision f) and the web's button. This client says how each piece is.

use std::time::Duration;

/// The cap on reading the server's capabilities. It is a small answer and the
/// states are refreshed on a clock, so a slow one is worth less than a frame.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(2);

/// How old a read may be before the next one is worth asking for. The server
/// itself asks every 15 s (`PROBE_EVERY`); asking faster would copy the same
/// answer.
pub const REFRESH_EVERY: Duration = Duration::from_secs(15);

/// A piece's name in the two languages every screen of Blazer speaks.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
pub struct PieceName {
    #[serde(default)]
    pub es: String,
    #[serde(default)]
    pub en: String,
}

/// One row of the server's `pieces`.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerPiece {
    /// The capability's name in the code (`runner`), never a container's.
    pub id: String,
    /// `service` (found at an address) or `builtin` (carried by the server).
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: PieceName,
    /// What starts working when it is on, in the code's words.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// The variable that would carry its address.
    #[serde(default)]
    pub url_env: String,
    /// The variable that would say where a restart is asked for.
    #[serde(default)]
    pub restart_env: String,
    #[serde(default)]
    pub address: Option<String>,
    /// `on`, `off`, `broken` («caída») or `no_key` («sin clave»).
    #[serde(default)]
    pub state: String,
    /// Why it is in that state, in the server's words. `None` when it is on.
    #[serde(default)]
    pub reason: Option<String>,
    /// What was done about a fall: `not_needed`, `restarted`, `failed` or
    /// `unavailable` (decision f).
    #[serde(default)]
    pub restart: String,
    #[serde(default)]
    pub can_restart: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub api: Option<u64>,
    /// When the server asked. `None` before the first probe.
    #[serde(default)]
    pub checked_at: Option<String>,
}

impl PieceName {
    /// The name in the reader's language, or the other one when only that one
    /// is there. A card that carries neither is not a name at all.
    fn pick(&self, spanish: bool) -> &str {
        let (first, other) = if spanish {
            (self.es.as_str(), self.en.as_str())
        } else {
            (self.en.as_str(), self.es.as_str())
        };
        let first = first.trim();
        if first.is_empty() {
            other.trim()
        } else {
            first
        }
    }
}

impl ServerPiece {
    /// The name in the reader's language, falling back to its id.
    pub fn label(&self, lang: &unic_langid::LanguageIdentifier) -> String {
        let picked = self.name.pick(is_spanish(lang));
        if picked.is_empty() {
            self.id.clone()
        } else {
            picked.to_string()
        }
    }

    /// `Ejecutor en jaula 0.4.0`, or just the name when it declares no version.
    pub fn heading(&self, lang: &unic_langid::LanguageIdentifier) -> String {
        let label = self.label(lang);
        match self.version.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
            Some(version) => format!("{label} {version}"),
            None => label,
        }
    }

    /// On, off, down or wanting a key — in the reader's language.
    pub fn state_word(&self, lang: &unic_langid::LanguageIdentifier) -> String {
        let key = match self.state.as_str() {
            "on" => Some("pieces-state-on"),
            "off" => Some("pieces-state-off"),
            "broken" => Some("pieces-state-broken"),
            "no_key" => Some("pieces-state-no-key"),
            _ => None,
        };
        match key {
            Some(key) => word(lang, key, &self.state),
            // A state this build does not know is shown as it came: a wrong
            // word is worse than the server's own.
            None => self.state.clone(),
        }
    }

    /// `enciende el coder, ejecutar órdenes` — what starts working when it is on.
    pub fn turns_on(&self, lang: &unic_langid::LanguageIdentifier) -> String {
        let what: Vec<String> = self
            .capabilities
            .iter()
            .map(|capability| {
                let key = format!("pieces-capability-{}", capability.replace('_', "-"));
                word(lang, &key, capability)
            })
            .collect();
        super::i18n::t(lang, "pieces-turns-on", &[("what", &what.join(", "))]).to_string()
    }

    /// The reason it is in that state, in the server's words — or the state
    /// itself when the server gave none. `None` when it is on: there is nothing
    /// to explain.
    pub fn detail(&self, lang: &unic_langid::LanguageIdentifier) -> Option<String> {
        if self.state == "on" {
            return None;
        }
        let reason = self.reason.as_deref().unwrap_or("").trim();
        if reason.is_empty() {
            Some(self.state_word(lang))
        } else {
            Some(reason.to_string())
        }
    }

    /// What was done about the fall (decision f), when the server says anything.
    pub fn restart_line(&self, lang: &unic_langid::LanguageIdentifier) -> Option<String> {
        match self.restart.as_str() {
            "restarted" => Some(word(lang, "pieces-restart-restarted", "restarted")),
            "failed" => Some(word(lang, "pieces-restart-failed", "restart failed")),
            "unavailable" => Some(super::i18n::t(
                lang,
                "pieces-restart-unavailable",
                &[("env", &self.restart_env)],
            )
            .to_string()),
            _ => None,
        }
    }
}

/// The rows a capabilities answer carries, or none when it carries none.
///
/// A row that cannot be read is dropped, not guessed at: the shape is the
/// server's promise and half a row is not a piece.
pub fn pieces_in(body: &serde_json::Value) -> Vec<ServerPiece> {
    body.get("pieces")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| serde_json::from_value::<ServerPiece>(row.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Read `/api/capabilities` and take its pieces. `client` is expected to carry
/// the bearer already (`server_agent::http_client`).
pub async fn fetch(
    client: &reqwest::Client,
    server_url: &str,
    timeout: Duration,
) -> Result<Vec<ServerPiece>, String> {
    let base = crate::server_agent::http_base(server_url);
    let res = client
        .get(format!("{base}/api/capabilities"))
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if !res.status().is_success() {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let body = res
        .json::<serde_json::Value>()
        .await
        .map_err(|error| error.to_string())?;
    Ok(pieces_in(&body))
}

fn is_spanish(lang: &unic_langid::LanguageIdentifier) -> bool {
    lang.language.as_str().eq_ignore_ascii_case("es")
}

/// A word of the catalog, or `fallback` when the catalog has no such key — a
/// capability this build does not know must read as itself, never as a
/// `{missing: …}` in the middle of a sentence.
fn word(lang: &unic_langid::LanguageIdentifier, key: &str, fallback: &str) -> String {
    let message = super::i18n::t_simple(lang, key).to_string();
    if message.starts_with("{missing") {
        fallback.to_string()
    } else {
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::i18n::{lang_en, lang_es};

    fn runner(state: &str) -> ServerPiece {
        ServerPiece {
            id: "runner".into(),
            kind: "service".into(),
            name: PieceName {
                es: "Ejecutor en jaula".into(),
                en: "Sandboxed runner".into(),
            },
            capabilities: vec!["coder".into(), "exec".into()],
            url_env: "BLAZER_RUNNER_URL".into(),
            restart_env: "BLAZER_RUNNER_RESTART_URL".into(),
            address: Some("http://blazer-runner:5100".into()),
            state: state.into(),
            reason: Some("no answer within 2 s at /health".into()),
            restart: "unavailable".into(),
            can_restart: false,
            version: None,
            api: None,
            checked_at: Some("2026-12-07T10:00:00Z".into()),
        }
    }

    #[test]
    fn a_piece_is_read_from_the_shape_the_server_publishes() {
        let body = serde_json::json!({
            "chat": true,
            "agentModel": "m",
            "pieces": [{
                "id": "runner",
                "kind": "service",
                "name": {"es": "Ejecutor en jaula", "en": "Sandboxed runner"},
                "capabilities": ["coder", "exec"],
                "urlEnv": "BLAZER_RUNNER_URL",
                "restartEnv": "BLAZER_RUNNER_RESTART_URL",
                "address": "http://blazer-runner:5100",
                "state": "broken",
                "reason": "no answer within 2 s at /health",
                "restart": "unavailable",
                "canRestart": false,
                "version": "0.4.0",
                "api": 1,
                "checkedAt": "2026-12-07T10:00:00Z"
            }]
        });
        let rows = pieces_in(&body);
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!(row.id, "runner");
        assert_eq!(row.state, "broken");
        assert!(!row.can_restart, "no supervisor is addressed: {row:?}");
        assert_eq!(row.version.as_deref(), Some("0.4.0"));
        assert_eq!(row.api, Some(1));
        assert_eq!(row.restart_env, "BLAZER_RUNNER_RESTART_URL");
    }

    #[test]
    fn a_server_that_publishes_no_pieces_is_silence_not_a_verdict() {
        // An older server: no key at all.
        assert!(pieces_in(&serde_json::json!({"chat": true, "agentModel": "m"})).is_empty());
        // Anything that is not an array of rows is refused rather than guessed.
        assert!(pieces_in(&serde_json::json!({"pieces": "nope"})).is_empty());
        assert!(pieces_in(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn the_name_is_the_one_the_screen_speaks() {
        let piece = runner("broken");
        assert_eq!(piece.label(&lang_es()), "Ejecutor en jaula");
        assert_eq!(piece.label(&lang_en()), "Sandboxed runner");
        let mut only_english = piece.clone();
        only_english.name.es.clear();
        assert_eq!(only_english.label(&lang_es()), "Sandboxed runner");
        let unnamed = ServerPiece {
            name: PieceName::default(),
            ..piece
        };
        assert_eq!(unnamed.label(&lang_es()), "runner");
    }

    #[test]
    fn every_state_has_its_word_and_an_unknown_one_says_itself() {
        assert_eq!(runner("on").state_word(&lang_es()), "encendida");
        assert_eq!(runner("off").state_word(&lang_es()), "apagada");
        assert_eq!(runner("broken").state_word(&lang_es()), "caída");
        assert_eq!(runner("no_key").state_word(&lang_es()), "sin clave");
        assert_eq!(runner("on").state_word(&lang_en()), "on");
        assert_eq!(runner("broken").state_word(&lang_en()), "down");
        // A state this build does not know is shown, never swallowed.
        assert_eq!(runner("starting").state_word(&lang_es()), "starting");
    }

    #[test]
    fn a_piece_says_what_it_turns_on_in_words() {
        assert_eq!(
            runner("on").turns_on(&lang_es()),
            "enciende el coder, ejecutar órdenes"
        );
        assert_eq!(
            runner("on").turns_on(&lang_en()),
            "turns on the coder, running commands"
        );
        // A capability nobody has a word for says itself.
        let odd = ServerPiece {
            capabilities: vec!["teleport".into()],
            ..runner("on")
        };
        assert_eq!(odd.turns_on(&lang_es()), "enciende teleport");
    }

    #[test]
    fn on_is_nothing_to_say_and_every_other_state_carries_its_reason() {
        let on = ServerPiece {
            state: "on".into(),
            reason: None,
            ..runner("on")
        };
        assert_eq!(on.detail(&lang_es()), None);

        let broken = runner("broken");
        assert_eq!(
            broken.detail(&lang_es()).as_deref(),
            Some("no answer within 2 s at /health")
        );
        // No reason from the server: the state itself is the sentence.
        let quiet = ServerPiece {
            reason: None,
            ..runner("off")
        };
        assert_eq!(quiet.detail(&lang_es()).as_deref(), Some("apagada"));
    }

    #[test]
    fn what_was_done_about_a_fall_is_said_only_when_it_happened() {
        let on = ServerPiece {
            state: "on".into(),
            restart: "not_needed".into(),
            ..runner("on")
        };
        assert_eq!(on.restart_line(&lang_es()), None);

        let done = ServerPiece {
            state: "on".into(),
            restart: "restarted".into(),
            ..runner("on")
        };
        assert_eq!(done.restart_line(&lang_es()).as_deref(), Some("se reinició"));

        let failed = ServerPiece {
            restart: "failed".into(),
            ..runner("broken")
        };
        assert_eq!(
            failed.restart_line(&lang_es()).as_deref(),
            Some("se reinició y no volvió")
        );

        let unavailable = runner("broken");
        let line = unavailable.restart_line(&lang_es()).unwrap_or_default();
        assert!(
            line.contains("BLAZER_RUNNER_RESTART_URL"),
            "the line says which variable would let the server restart it: {line}"
        );
    }

    #[test]
    fn the_version_travels_with_the_name_when_the_piece_declares_one() {
        let with_version = ServerPiece {
            version: Some("0.4.0".into()),
            ..runner("on")
        };
        assert_eq!(with_version.heading(&lang_en()), "Sandboxed runner 0.4.0");
        assert_eq!(runner("on").heading(&lang_en()), "Sandboxed runner");
    }
}
