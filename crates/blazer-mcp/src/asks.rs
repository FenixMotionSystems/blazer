//! What a connector asks of the person, and what it asks *now* that it did not
//! ask when they said yes.
//!
//! Design: `design-notes/diseno/2026-12-01-conectores-api-estable.md`, §3.4.
//! The enable screen has to say in plain words what a connector wants —
//! "these five tools ask every time", "these two only read" — and an update
//! that asks for more has to turn the connector off and ask again, like the
//! Deck's "now it also wants: network".
//!
//! What a connector asks comes from two places and neither is enough alone:
//! its card (`always_ask`, `untrusted_output`) and the standard annotations of
//! each tool (`readOnlyHint`, `destructiveHint`). A tool that stops claiming to
//! be read-only is asking for more even when the card did not change, which is
//! the case a comparison made only of cards would miss.

use crate::card::ConnectorCard;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// What one tool claims about itself, the bit of `tools/list` a decision uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolClaims<'a> {
    pub name: &'a str,
    pub read_only: Option<bool>,
    pub destructive: Option<bool>,
}

/// Everything a connector asks of the person, as a screen shows it and as the
/// next version is compared with the one they said yes to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorDemands {
    /// The card's id and version, so the screen can say which version it is
    /// looking at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Tools that ask a person every time, YOLO included.
    #[serde(default)]
    pub always_ask: Vec<String>,
    /// Tools whose answer arrives wrapped as untrusted content.
    #[serde(default)]
    pub untrusted_output: Vec<String>,
    /// Tools the server claims only read: the hints that cost less care once
    /// the person accepts them.
    #[serde(default)]
    pub read_only: Vec<String>,
    /// Tools the server says may change something.
    #[serde(default)]
    pub destructive: Vec<String>,
}

impl ConnectorDemands {
    /// Read what a connector asks: its card, when it has one, and what each of
    /// its tools claims.
    pub fn of(card: Option<&ConnectorCard>, tools: &[ToolClaims<'_>]) -> Self {
        let mut demands = ConnectorDemands::default();
        if let Some(card) = card {
            demands.id = card.id.clone();
            demands.version = card.version.clone();
            demands.always_ask = card.always_ask.clone();
            demands.untrusted_output = card.untrusted_output.clone().unwrap_or_default();
        }
        for tool in tools {
            if tool.read_only == Some(true) {
                demands.read_only.push(tool.name.to_string());
            }
            if tool.destructive == Some(true) {
                demands.destructive.push(tool.name.to_string());
            }
        }
        demands.always_ask.sort();
        demands.always_ask.dedup();
        demands.untrusted_output.sort();
        demands.untrusted_output.dedup();
        demands.read_only.sort();
        demands.destructive.sort();
        demands
    }

    /// What this asks that `previous` did not. Empty means the connector asks
    /// no more than the person already said yes to, and nothing has to happen.
    pub fn increases_over(&self, previous: &ConnectorDemands) -> Vec<Demand> {
        let mut more = Vec::new();
        // A tool that now wants a yes every time.
        for tool in &self.always_ask {
            if !previous.always_ask.contains(tool) {
                more.push(Demand::AlwaysAsk(tool.clone()));
            }
        }
        // A tool that used to say it only reads and no longer says it. When it
        // now asks every time, that first line already covers it: one reason
        // is enough for one question.
        for tool in &previous.read_only {
            if !self.read_only.contains(tool) && !self.always_ask.contains(tool) {
                more.push(Demand::ReadOnlyLost(tool.clone()));
            }
        }
        // A tool that now says it may change something.
        for tool in &self.destructive {
            if !previous.destructive.contains(tool) {
                more.push(Demand::Destructive(tool.clone()));
            }
        }
        // A tool whose answer used to be wrapped and no longer is: the
        // connector is asking to be believed about it.
        for tool in &previous.untrusted_output {
            if !self.untrusted_output.contains(tool) {
                more.push(Demand::OutputTrusted(tool.clone()));
            }
        }
        more
    }
}

/// One thing a connector asks now that it did not ask before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Demand {
    /// A tool that now wants a yes every time.
    AlwaysAsk(String),
    /// A tool that used to say it only reads and no longer does.
    ReadOnlyLost(String),
    /// A tool that now says it may change something.
    Destructive(String),
    /// A tool whose answer used to be wrapped and now arrives as the
    /// connector's own words.
    OutputTrusted(String),
}

impl Demand {
    /// A stable name for a screen to translate; the words themselves belong
    /// to the interface, in its two languages.
    pub fn kind(&self) -> &'static str {
        match self {
            Demand::AlwaysAsk(_) => "always_ask",
            Demand::ReadOnlyLost(_) => "read_only_lost",
            Demand::Destructive(_) => "destructive",
            Demand::OutputTrusted(_) => "output_trusted",
        }
    }

    /// The same thing in one English line, for a log, a tool result or the
    /// checker. A screen shows it translated.
    pub fn describe_en(&self) -> String {
        match self {
            Demand::AlwaysAsk(tool) => format!("always ask about '{tool}'"),
            Demand::ReadOnlyLost(tool) => format!("'{tool}' no longer says it only reads"),
            Demand::Destructive(tool) => format!("'{tool}' now says it may change something"),
            Demand::OutputTrusted(tool) => {
                format!("'{tool}' no longer marks its answer as untrusted")
            }
        }
    }

    pub fn tool(&self) -> &str {
        match self {
            Demand::AlwaysAsk(tool)
            | Demand::ReadOnlyLost(tool)
            | Demand::Destructive(tool)
            | Demand::OutputTrusted(tool) => tool,
        }
    }
}

/// The demands each server's person has already said yes to, kept in one small
/// file next to the rest of Blazer's configuration.
///
/// It is a record of consent, not a cache: it is written when a person says yes
/// — switching the connector on, or accepting what an update asks — and never
/// just because a connector was seen. It is read to answer one question: does
/// this connector ask for more than it did when they said yes?
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acceptance {
    #[serde(default)]
    pub servers: BTreeMap<String, ConnectorDemands>,
}

impl Acceptance {
    /// `~/.blazer/connector-cards.json`, or `BLAZER_CONNECTOR_CARDS_FILE` when
    /// set, which is how a test keeps away from the person's own file.
    pub fn home_path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("BLAZER_CONNECTOR_CARDS_FILE").filter(|p| !p.is_empty())
        {
            return Some(PathBuf::from(path));
        }
        Some(blazer_core::blazer_dir().join("connector-cards.json"))
    }

    /// The recorded yeses in `path`; none when there is no file or it does not
    /// parse, which reads as "nothing has been accepted yet".
    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }

    pub fn accepted(&self, server: &str) -> Option<&ConnectorDemands> {
        self.servers.get(server)
    }

    pub fn accept(&mut self, server: &str, demands: ConnectorDemands) {
        self.servers.insert(server.to_string(), demands);
    }

    pub fn withdraw(&mut self, server: &str) {
        self.servers.remove(server);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(version: &str, always_ask: &[&str], untrusted: &[&str]) -> ConnectorCard {
        ConnectorCard {
            api: 1,
            id: Some("dev.example.mail".to_string()),
            version: Some(version.to_string()),
            always_ask: always_ask.iter().map(|t| t.to_string()).collect(),
            untrusted_output: Some(untrusted.iter().map(|t| t.to_string()).collect()),
            ..ConnectorCard::default()
        }
    }

    fn claims<'a>(name: &'a str, read_only: Option<bool>, destructive: Option<bool>) -> ToolClaims<'a> {
        ToolClaims {
            name,
            read_only,
            destructive,
        }
    }

    #[test]
    fn what_a_connector_asks_comes_from_its_card_and_from_each_tool() {
        let card = card("0.3.0", &["mail_send"], &["mail_read"]);
        let tools = [
            claims("mail_read", Some(true), None),
            claims("mail_send", Some(false), Some(true)),
            claims("mail_anon", None, None),
        ];
        let demands = ConnectorDemands::of(Some(&card), &tools);
        assert_eq!(demands.version.as_deref(), Some("0.3.0"));
        assert_eq!(demands.always_ask, vec!["mail_send".to_string()]);
        assert_eq!(demands.untrusted_output, vec!["mail_read".to_string()]);
        assert_eq!(demands.read_only, vec!["mail_read".to_string()]);
        assert_eq!(demands.destructive, vec!["mail_send".to_string()]);
    }

    #[test]
    fn a_server_with_no_card_still_has_what_its_tools_claim() {
        let demands = ConnectorDemands::of(None, &[claims("leer", Some(true), None)]);
        assert!(demands.always_ask.is_empty());
        assert_eq!(demands.read_only, vec!["leer".to_string()]);
    }

    // The comparison the design asks for: an update that asks more turns the
    // connector off and asks again.
    #[test]
    fn a_new_version_that_asks_more_is_named_tool_by_tool() {
        let before = ConnectorDemands::of(
            Some(&card("0.3.0", &["mail_send"], &["mail_read"])),
            &[
                claims("mail_read", Some(true), None),
                claims("mail_send", None, Some(true)),
            ],
        );
        // Same version's card, but `mail_read` no longer claims to read only
        // and a new tool wants a yes every time.
        let after = ConnectorDemands::of(
            Some(&card("0.4.0", &["mail_send", "mail_delete"], &["mail_read"])),
            &[
                claims("mail_read", None, None),
                claims("mail_send", None, Some(true)),
                claims("mail_delete", None, Some(true)),
            ],
        );
        let mut increases = after.increases_over(&before);
        increases.sort_by(|a, b| a.tool().cmp(b.tool()));
        assert_eq!(
            increases,
            vec![
                Demand::AlwaysAsk("mail_delete".to_string()),
                Demand::Destructive("mail_delete".to_string()),
                Demand::ReadOnlyLost("mail_read".to_string()),
            ]
        );
    }

    #[test]
    fn a_tool_that_stops_asking_every_time_is_not_more() {
        let before = ConnectorDemands::of(
            Some(&card("0.3.0", &["mail_send"], &["mail_read"])),
            &[claims("mail_read", Some(true), None)],
        );
        let after = ConnectorDemands::of(
            Some(&card("0.3.1", &[], &["mail_read"])),
            &[claims("mail_read", Some(true), None)],
        );
        assert!(
            after.increases_over(&before).is_empty(),
            "asking less is not something to stop the connector for"
        );
    }

    // A tool whose answer stops being wrapped is asking for more trust than it
    // had, so it is worth a yes of its own.
    #[test]
    fn a_tool_whose_answer_stops_being_wrapped_is_more() {
        let before = ConnectorDemands::of(
            Some(&card("0.3.0", &[], &["mail_read"])),
            &[claims("mail_read", None, None)],
        );
        let after = ConnectorDemands::of(
            Some(&card("0.4.0", &[], &[])),
            &[claims("mail_read", None, None)],
        );
        assert_eq!(
            after.increases_over(&before),
            vec![Demand::OutputTrusted("mail_read".to_string())]
        );
    }

    #[test]
    fn a_new_tool_that_reads_only_is_not_a_new_question() {
        let before = ConnectorDemands::of(None, &[claims("leer", Some(true), None)]);
        let after = ConnectorDemands::of(
            None,
            &[
                claims("leer", Some(true), None),
                claims("mirar", Some(true), None),
            ],
        );
        assert!(after.increases_over(&before).is_empty());
    }

    // The same card read twice is not an update: nothing has to happen.
    #[test]
    fn a_card_that_did_not_change_asks_nothing_new() {
        let card = card("0.3.0", &["mail_send"], &["mail_read"]);
        let tools = [
            claims("mail_read", Some(true), None),
            claims("mail_send", None, Some(true)),
        ];
        let first = ConnectorDemands::of(Some(&card), &tools);
        let second = ConnectorDemands::of(Some(&card), &tools);
        assert!(second.increases_over(&first).is_empty());
    }

    #[test]
    fn the_accepted_demands_are_saved_next_to_the_rest_and_read_back() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connector-cards.json");
        let mut acceptance = Acceptance::load_from(&path);
        assert!(acceptance.accepted("correo").is_none(), "no file means none");

        let demands = ConnectorDemands::of(Some(&card("0.3.0", &["mail_send"], &[])), &[]);
        acceptance.accept("correo", demands.clone());
        acceptance.save_to(&path).unwrap();

        let read = Acceptance::load_from(&path);
        assert_eq!(read.accepted("correo"), Some(&demands));

        let mut again = read;
        again.withdraw("correo");
        assert!(again.accepted("correo").is_none());
    }
}
