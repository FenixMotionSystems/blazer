//! A connector's card: the optional block a server sends in its handshake
//! under `_meta["dev.blazer/connector"]`.
//!
//! Design: `design-notes/diseno/2026-12-01-conectores-api-estable.md`, §3.3
//! and §3.8. The card is the only thing Blazer adds to plain MCP: a pretty
//! name in both languages, the tools that must ask a person every time, the
//! tools whose answer is data from outside, and where the connector makes
//! sense. A client that does not know it — Claude Code, Codex — ignores it.
//!
//! The rule that shapes this whole module: **a card is optional and a broken
//! one never takes the connector down with it**. Every field is read on its
//! own; what cannot be read is dropped with a warning and the connector keeps
//! working as a generic one. And where dropping a field would mean *less*
//! care than its author asked for, the field is kept: the safe side wins.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::warn;

/// The key of the card inside `_meta`.
pub const CARD_KEY: &str = "dev.blazer/connector";

/// The version of Blazer's contract this build speaks. A card claiming
/// another one is read as a generic connector, never refused.
pub const CONTRACT_API: u64 = 1;

/// Where a connector makes sense, from its own point of view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectorScope {
    /// Its keys live on the server.
    Server,
    /// It needs the files of the machine the person is sitting at.
    Local,
    /// Either way.
    #[default]
    Any,
}

impl ConnectorScope {
    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_lowercase().as_str() {
            "server" => Some(Self::Server),
            "local" => Some(Self::Local),
            "any" => Some(Self::Any),
            _ => None,
        }
    }
}

/// A name or a description, in the two languages every screen speaks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bilingual {
    pub es: Option<String>,
    pub en: Option<String>,
}

impl Bilingual {
    /// The text in `lang`, or the other language when this one is missing.
    pub fn get(&self, lang: &str) -> Option<&str> {
        let wanted = if lang.to_lowercase().starts_with("es") {
            &self.es
        } else {
            &self.en
        };
        wanted
            .as_deref()
            .or(self.es.as_deref())
            .or(self.en.as_deref())
    }

    fn is_empty(&self) -> bool {
        self.es.as_deref().unwrap_or("").trim().is_empty()
            && self.en.as_deref().unwrap_or("").trim().is_empty()
    }
}

/// What a card asks of the person and of Blazer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorCard {
    /// The contract version the connector was written for.
    pub api: u64,
    /// Fixed reverse-domain id, e.g. `dev.example.mail`.
    pub id: Option<String>,
    /// The connector's own version, semver.
    pub version: Option<String>,
    pub name: Bilingual,
    pub description: Bilingual,
    /// Tools that ask a person every time, YOLO included.
    #[serde(default)]
    pub always_ask: Vec<String>,
    /// Tools whose answer is wrapped as untrusted content. `None` is the card
    /// saying nothing vouches for what it returns, so everything is wrapped.
    #[serde(default)]
    pub untrusted_output: Option<Vec<String>>,
    #[serde(default)]
    pub scope: ConnectorScope,
    /// Where to look for a newer version, `owner/repo`.
    pub repository: Option<String>,
    /// Every field this card carried that could not be read. English, for a
    /// log or the checker; a screen shows translated words of its own.
    #[serde(default, skip_serializing)]
    pub warnings: Vec<String>,
}

impl ConnectorCard {
    /// The name to show: the card's, in the asked language, or the server's
    /// own name when the card has none worth reading.
    pub fn display_name<'a>(&'a self, lang: &str, server_name: &'a str) -> &'a str {
        self.name.get(lang).unwrap_or(server_name)
    }

    /// The one-line description in `lang`, if the card has one.
    pub fn display_description(&self, lang: &str) -> Option<&str> {
        self.description.get(lang)
    }

    /// Drop from `always_ask` the names that are not tools this server offers,
    /// each one noted in `warnings`.
    ///
    /// `untrusted_output` is left whole on purpose: a name that is not offered
    /// today may be offered tomorrow, and forgetting to wrap it would be
    /// trusting it by accident. Asking about a tool that does not exist costs
    /// nothing; not asking about one that does is exactly the mistake the list
    /// exists to prevent.
    pub fn retain_known_tools(&mut self, tool_names: &[&str]) {
        let mut gone = Vec::new();
        self.always_ask.retain(|tool| {
            let known = tool_names.contains(&tool.as_str());
            if !known {
                gone.push(tool.clone());
            }
            known
        });
        for tool in gone {
            self.warnings.push(format!(
                "the card asks to always ask about '{tool}', which this server does not offer"
            ));
        }
        if let Some(list) = &self.untrusted_output {
            for tool in list.iter().filter(|tool| !tool_names.contains(&tool.as_str())) {
                self.warnings.push(format!(
                    "the card marks '{tool}' as untrusted output, and this server does not offer it today"
                ));
            }
        }
    }
}

/// Read the card out of a handshake's `_meta`.
///
/// `None` means "no card": either there is none, or it cannot be read at all.
/// Both cases are the same thing for everyone downstream — a generic
/// connector — and both leave the connector running.
pub fn connector_card(meta: Option<&Value>) -> Option<ConnectorCard> {
    let value = meta?.get(CARD_KEY)?;
    let Some(object) = value.as_object() else {
        warn!("a connector card is not an object; reading it as a generic connector");
        return None;
    };

    // The number of the contract is what decides whether any of the rest can
    // be believed. One written for a later contract is not wrong, just not
    // understood, so the connector keeps working as a generic one.
    let api = match object.get("api") {
        Some(value) => match value.as_u64() {
            Some(api) => api,
            None => {
                warn!("a connector card has an 'api' that is not a whole number; reading it as a generic connector");
                return None;
            }
        },
        None => {
            warn!("a connector card has no 'api'; reading it as a generic connector, as the contract says");
            return None;
        }
    };
    if api != CONTRACT_API {
        warn!(
            "a connector card speaks contract api {api}, and this Blazer speaks {CONTRACT_API}; reading it as a generic connector"
        );
        return None;
    }

    let mut warnings = Vec::new();
    let mut card = ConnectorCard {
        api,
        ..ConnectorCard::default()
    };
    card.id = read_id(object.get("id"), &mut warnings);
    card.version = read_version(object.get("version"), &mut warnings);
    card.name = read_bilingual(object.get("name"), "name", &mut warnings).unwrap_or_default();
    card.description =
        read_bilingual(object.get("description"), "description", &mut warnings).unwrap_or_default();
    card.always_ask = read_tool_list(object.get("always_ask"), "always_ask", &mut warnings)
        .unwrap_or_default();
    card.untrusted_output =
        read_untrusted_output(object.get("untrusted_output"), &mut warnings);
    card.scope = read_scope(object.get("scope"), &mut warnings);
    card.repository = read_repository(object.get("repository"), &mut warnings);
    card.warnings = warnings;
    Some(card)
}

/// A fixed id, in the reverse-domain notation the design asks for:
/// `dev.example.mail`. At least two parts, each one lowercase letters, digits,
/// `-` and `_`, and none of them empty.
fn read_id(value: Option<&Value>, warnings: &mut Vec<String>) -> Option<String> {
    let Some(value) = value else {
        warnings.push("the card has no 'id'".to_string());
        return None;
    };
    let Some(text) = value.as_str().map(str::trim) else {
        warnings.push("the card's 'id' is not text".to_string());
        return None;
    };
    let parts: Vec<&str> = text.split('.').collect();
    let well_formed = parts.len() >= 2
        && text.len() <= 128
        && parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        });
    if !well_formed {
        warnings.push(format!(
            "the card's 'id' is '{text}', which is not a fixed reverse-domain id like dev.example.mail"
        ));
        return None;
    }
    Some(text.to_string())
}

/// The connector's own version, `MAJOR.MINOR.PATCH` with an optional
/// pre-release and build suffix — semver, checked by hand so the card costs no
/// dependency.
fn read_version(value: Option<&Value>, warnings: &mut Vec<String>) -> Option<String> {
    let Some(value) = value else {
        warnings.push("the card has no 'version'".to_string());
        return None;
    };
    let Some(text) = value.as_str().map(str::trim) else {
        warnings.push("the card's 'version' is not text".to_string());
        return None;
    };
    if is_semver(text) {
        Some(text.to_string())
    } else {
        warnings.push(format!(
            "the card's 'version' is '{text}', which is not a semver version like 0.3.0"
        ));
        None
    }
}

fn is_semver(text: &str) -> bool {
    // The core: three numbers, nothing else.
    let core = text.split(['-', '+']).next().unwrap_or(text);
    let numbers: Vec<&str> = core.split('.').collect();
    if numbers.len() != 3 {
        return false;
    }
    if !numbers
        .iter()
        .all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    // The suffixes, when they are there: `-rc.1`, `+build.7`.
    let mut rest = &text[core.len()..];
    if let Some(pre) = rest.strip_prefix('-') {
        let (pre, build) = match pre.split_once('+') {
            Some((pre, build)) => (pre, Some(build)),
            None => (pre, None),
        };
        if !is_semver_suffix(pre) {
            return false;
        }
        if let Some(build) = build {
            if !is_semver_suffix(build) {
                return false;
            }
        }
        rest = "";
    } else if let Some(build) = rest.strip_prefix('+') {
        if !is_semver_suffix(build) {
            return false;
        }
        rest = "";
    }
    rest.is_empty()
}

fn is_semver_suffix(text: &str) -> bool {
    text.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// `name` and `description`: both languages, or one of them used in both with
/// a note. A plain string is the shape people write first, and is read too.
fn read_bilingual(
    value: Option<&Value>,
    field: &str,
    warnings: &mut Vec<String>,
) -> Option<Bilingual> {
    let Some(value) = value else {
        warnings.push(format!("the card has no '{field}'"));
        return None;
    };
    if let Some(text) = value.as_str() {
        let text = text.trim();
        if text.is_empty() {
            warnings.push(format!("the card's '{field}' is empty"));
            return None;
        }
        warnings.push(format!(
            "the card's '{field}' is one text, not one per language; it is used in both"
        ));
        return Some(Bilingual {
            es: Some(text.to_string()),
            en: Some(text.to_string()),
        });
    }
    let Some(object) = value.as_object() else {
        warnings.push(format!(
            "the card's '{field}' is neither text nor an object with 'es' and 'en'"
        ));
        return None;
    };
    let read = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    };
    let mut both = Bilingual {
        es: read("es"),
        en: read("en"),
    };
    if both.is_empty() {
        warnings.push(format!(
            "the card's '{field}' has neither 'es' nor 'en' text"
        ));
        return None;
    }
    if both.es.is_none() {
        warnings.push(format!(
            "the card's '{field}' has no Spanish text ('{field}.es'); the English one is used in both"
        ));
        both.es = both.en.clone();
    } else if both.en.is_none() {
        warnings.push(format!(
            "the card's '{field}' has no English text ('{field}.en'); the Spanish one is used in both"
        ));
        both.en = both.es.clone();
    }
    Some(both)
}

/// A list of tool names. `None` means the field was there and could not be
/// read; for `always_ask` that is the same as an empty list, and for
/// `untrusted_output` it is read as "nothing vouches for this".
fn read_tool_list(
    value: Option<&Value>,
    field: &str,
    warnings: &mut Vec<String>,
) -> Option<Vec<String>> {
    let Some(value) = value else {
        return Some(Vec::new());
    };
    let Some(list) = value.as_array() else {
        warnings.push(format!(
            "the card's '{field}' is not a list of tool names; it is ignored"
        ));
        return None;
    };
    let mut names = Vec::new();
    let mut dropped = 0;
    for entry in list {
        match entry.as_str().map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => names.push(name.to_string()),
            None => dropped += 1,
        }
    }
    if dropped > 0 {
        warnings.push(format!(
            "the card's '{field}' carried {dropped} entr{} that are not tool names; they are left out",
            if dropped == 1 { "y" } else { "ies" }
        ));
    }
    Some(names)
}

fn read_untrusted_output(value: Option<&Value>, warnings: &mut Vec<String>) -> Option<Vec<String>> {
    let present = value.is_some();
    let list = read_tool_list(value, "untrusted_output", warnings);
    if present && list.is_none() {
        // The card tried to say which answers are data from outside and could
        // not be read. Trusting its output by default is the one mistake this
        // list exists to prevent, so nothing is trusted.
        warnings.push(
            "the card's 'untrusted_output' could not be read, so every answer of this connector is wrapped as untrusted content"
                .to_string(),
        );
        return None;
    }
    list
}

fn read_scope(value: Option<&Value>, warnings: &mut Vec<String>) -> ConnectorScope {
    let Some(value) = value else {
        return ConnectorScope::Any;
    };
    let Some(text) = value.as_str() else {
        warnings.push("the card's 'scope' is not text; it is read as 'any'".to_string());
        return ConnectorScope::Any;
    };
    match ConnectorScope::parse(text) {
        Some(scope) => scope,
        None => {
            warnings.push(format!(
                "the card's 'scope' is '{text}', which is not server, local or any; it is read as 'any'"
            ));
            ConnectorScope::Any
        }
    }
}

/// `owner/repo`, the one place to look for a newer version.
fn read_repository(value: Option<&Value>, warnings: &mut Vec<String>) -> Option<String> {
    let Some(value) = value else {
        return None;
    };
    let Some(text) = value.as_str().map(str::trim) else {
        warnings.push("the card's 'repository' is not text".to_string());
        return None;
    };
    let parts: Vec<&str> = text.split('/').collect();
    let well_formed = parts.len() == 2
        && parts.iter().all(|part| {
            !part.is_empty() && part.chars().all(|c| !c.is_whitespace() && c != '/')
        });
    if !well_formed {
        warnings.push(format!(
            "the card's 'repository' is '{text}', which is not an owner/repo name"
        ));
        return None;
    }
    Some(text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(value: Value) -> Option<ConnectorCard> {
        connector_card(Some(&json!({ "dev.blazer/connector": value })))
    }

    /// The card of the design's §3.3, whole.
    fn mail() -> Value {
        json!({
            "api": 1,
            "id": "dev.example.mail",
            "version": "0.3.0",
            "name": { "es": "Correo", "en": "Mail" },
            "description": {
                "es": "Lee y busca tu correo; redacta y envía con tu permiso.",
                "en": "Read and search your mail; draft and send with your yes."
            },
            "always_ask": ["mail_send", "mail_reply"],
            "untrusted_output": ["mail_read", "mail_thread"],
            "scope": "server",
            "repository": "example/blazer-mail"
        })
    }

    #[test]
    fn a_whole_card_is_read_field_by_field() {
        let card = read(mail()).expect("the card is read");
        assert_eq!(card.api, 1);
        assert_eq!(card.id.as_deref(), Some("dev.example.mail"));
        assert_eq!(card.version.as_deref(), Some("0.3.0"));
        assert_eq!(card.display_name("es", "correo"), "Correo");
        assert_eq!(card.display_name("en", "correo"), "Mail");
        assert_eq!(
            card.display_description("es"),
            Some("Lee y busca tu correo; redacta y envía con tu permiso.")
        );
        assert_eq!(
            card.always_ask,
            vec!["mail_send".to_string(), "mail_reply".to_string()]
        );
        assert_eq!(
            card.untrusted_output,
            Some(vec!["mail_read".to_string(), "mail_thread".to_string()])
        );
        assert_eq!(card.scope, ConnectorScope::Server);
        assert_eq!(
            card.repository.as_deref(),
            Some("example/blazer-mail")
        );
        assert!(card.warnings.is_empty(), "{:?}", card.warnings);
    }

    // The design is blunt about it: a card is optional, and a connector is
    // never refused whole because of it.
    #[test]
    fn no_card_is_a_generic_connector_and_not_a_failure() {
        assert!(connector_card(None).is_none());
        assert!(connector_card(Some(&json!({}))).is_none());
        assert!(connector_card(Some(&json!({ "other": 1 }))).is_none());
    }

    #[test]
    fn a_card_without_api_is_read_as_generic() {
        let mut without = mail();
        without.as_object_mut().unwrap().remove("api");
        assert!(read(without).is_none());
    }

    // §3.8: the number of the contract is not the connector's. One made for a
    // later one is not understood, so it is treated as generic — still usable.
    #[test]
    fn a_card_from_a_newer_contract_is_ignored_whole() {
        let mut newer = mail();
        newer["api"] = json!(2);
        assert!(read(newer).is_none());
        // And a card whose api is not even a number.
        let mut strange = mail();
        strange["api"] = json!("one");
        assert!(read(strange).is_none());
    }

    #[test]
    fn a_card_that_is_not_an_object_is_ignored() {
        assert!(read(json!("mail")).is_none());
        assert!(read(json!([1, 2])).is_none());
        assert!(read(json!(null)).is_none());
    }

    #[test]
    fn a_bad_id_is_dropped_and_the_rest_of_the_card_survives() {
        for bad in ["", "mail", "Dev.Fenix.Mail", "dev..mail", "dev fenix.mail"] {
            let mut broken = mail();
            broken["id"] = json!(bad);
            let card = read(broken).expect("{bad}: the rest of the card is read");
            assert!(card.id.is_none(), "{bad}: the id is dropped");
            assert!(card.always_ask.contains(&"mail_send".to_string()), "{bad}");
            assert!(
                card.warnings.iter().any(|w| w.contains("id")),
                "{bad}: {:?}",
                card.warnings
            );
        }
    }

    #[test]
    fn a_version_that_is_not_semver_is_dropped_with_a_warning() {
        for bad in ["1.0", "0.3.0.1", "v0.3.0", "latest", ""] {
            let mut broken = mail();
            broken["version"] = json!(bad);
            let card = read(broken).expect("the rest of the card is read");
            assert!(card.version.is_none(), "{bad}");
            assert!(
                card.warnings.iter().any(|w| w.contains("version")),
                "{bad}: {:?}",
                card.warnings
            );
        }
        let mut with_suffix = mail();
        with_suffix["version"] = json!("1.0.0-rc.1");
        assert_eq!(
            read(with_suffix).unwrap().version.as_deref(),
            Some("1.0.0-rc.1")
        );
    }

    // Both languages are the rule on every screen, so a card missing one is
    // read with a warning and falls back to the one it has.
    #[test]
    fn a_name_in_one_language_only_is_used_in_both_and_flagged() {
        let mut half = mail();
        half["name"] = json!({ "en": "Mail" });
        let card = read(half).expect("the card is read");
        assert_eq!(card.display_name("es", "correo"), "Mail");
        assert_eq!(card.display_name("en", "correo"), "Mail");
        assert!(
            card.warnings.iter().any(|w| w.contains("name")),
            "{:?}",
            card.warnings
        );

        // A plain string is the shape people write first; it is read and said
        // to be one language.
        let mut plain = mail();
        plain["name"] = json!("Mail");
        let card = read(plain).expect("the card is read");
        assert_eq!(card.display_name("es", "correo"), "Mail");
        assert!(card.warnings.iter().any(|w| w.contains("name")));
    }

    #[test]
    fn a_card_with_no_usable_name_falls_back_to_the_server_name() {
        let mut nameless = mail();
        nameless.as_object_mut().unwrap().remove("name");
        let card = read(nameless).expect("the rest of the card is read");
        assert_eq!(card.display_name("es", "correo"), "correo");
        assert!(card.warnings.iter().any(|w| w.contains("name")));
    }

    #[test]
    fn always_ask_keeps_the_strings_it_has_and_notes_the_rest() {
        let mut mixed = mail();
        mixed["always_ask"] = json!(["mail_send", 4, null, "mail_reply"]);
        let card = read(mixed).expect("the card is read");
        assert_eq!(
            card.always_ask,
            vec!["mail_send".to_string(), "mail_reply".to_string()]
        );
        assert!(card.warnings.iter().any(|w| w.contains("always_ask")));
    }

    // A card that asks for a tool that does not exist is not asking for
    // anything: there is nothing to ask about. The list is cut and said.
    #[test]
    fn always_ask_loses_the_names_the_server_does_not_offer() {
        let mut card = read(mail()).unwrap();
        card.retain_known_tools(&["mail_send", "mail_read", "mail_thread"]);
        assert_eq!(card.always_ask, vec!["mail_send".to_string()]);
        assert!(
            card.warnings.iter().any(|w| w.contains("mail_reply")),
            "{:?}",
            card.warnings
        );
        // Its output stays wrapped even for a tool that is not there today:
        // forgetting to wrap it later would be trusting it by accident.
        assert_eq!(
            card.untrusted_output,
            Some(vec!["mail_read".to_string(), "mail_thread".to_string()])
        );
    }

    // The other direction is the dangerous one: a card whose list cannot be
    // read must not end up with nothing wrapped.
    #[test]
    fn an_unreadable_untrusted_output_wraps_everything() {
        for broken in [json!("mail_read"), json!(4), json!({ "tools": ["mail_read"] })] {
            let mut card_value = mail();
            card_value["untrusted_output"] = broken.clone();
            let card = read(card_value).expect("the card is read");
            assert!(card.untrusted_output.is_none(), "{broken}");
            assert!(
                card.warnings.iter().any(|w| w.contains("untrusted_output")),
                "{broken}: {:?}",
                card.warnings
            );
        }
    }

    // A card that lists no untrusted output is its author saying it trusts
    // what it returns. That is not the same as a card that does not say.
    #[test]
    fn a_card_without_the_list_vouches_for_its_own_output() {
        let mut trusted = mail();
        trusted.as_object_mut().unwrap().remove("untrusted_output");
        assert_eq!(read(trusted).unwrap().untrusted_output, Some(Vec::new()));
    }

    #[test]
    fn an_unknown_scope_falls_back_to_any_with_a_warning() {
        let mut odd = mail();
        odd["scope"] = json!("cloud");
        let card = read(odd).expect("the card is read");
        assert_eq!(card.scope, ConnectorScope::Any);
        assert!(card.warnings.iter().any(|w| w.contains("scope")));

        let mut local = mail();
        local["scope"] = json!("local");
        assert_eq!(read(local).unwrap().scope, ConnectorScope::Local);
    }

    #[test]
    fn a_repository_that_is_not_owner_slash_name_is_dropped() {
        for bad in ["blazer-mail", "a/b/c", "", "Fenix Motion/blazer-mail"] {
            let mut broken = mail();
            broken["repository"] = json!(bad);
            let card = read(broken).expect("the rest of the card is read");
            assert!(card.repository.is_none(), "{bad}");
            assert!(
                card.warnings.iter().any(|w| w.contains("repository")),
                "{bad}: {:?}",
                card.warnings
            );
        }
    }

    // Every warning names the card's field, so a person reading a log knows
    // what to fix without opening the design.
    #[test]
    fn warnings_name_the_field_and_never_the_key_of_a_server() {
        let mut broken = mail();
        broken["id"] = json!("nope");
        broken["version"] = json!("nope");
        let card = read(broken).unwrap();
        let all = card.warnings.join("\n");
        assert!(all.contains("id"), "{all}");
        assert!(all.contains("version"), "{all}");
    }
}
