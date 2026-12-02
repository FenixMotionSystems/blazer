//! `/extras` (also `/conectores`, `/connectors`) lists Blazer's connectors and
//! switches one on or off in `~/.blazer/connectors.json`. The agents re-read
//! that file every turn, so the TUI only has to read and write it.

use super::App;
use crate::tui::i18n;
use blazer_common::connectors::{connector_by_id, ConnectorsConfig, CONNECTORS};
use blazer_mcp::asks::{ConnectorDemands, Demand};
use blazer_mcp::card::ConnectorCard;
use blazer_mcp::McpConnectionManager;
use std::path::Path;
use unic_langid::LanguageIdentifier;

/// One MCP connector as the screen shows it: what its card says, what it asks
/// now, what its person already said yes to, and what it asks for beyond that.
pub(super) struct McpConnectorView {
    pub name: String,
    pub card: ConnectorCard,
    pub demands: ConnectorDemands,
    pub increases: Vec<Demand>,
    /// The last call it failed, as `tool: reason`. A connector can be on and
    /// still fail every call, and this is the line that says why (03-12).
    pub last_error: Option<String>,
}

impl App {
    pub(super) fn extras_command(&mut self, args: &str) -> String {
        let Some(path) = ConnectorsConfig::home_path() else {
            return i18n::t_simple(&self.lang, "extras-no-home").into_owned();
        };
        let manager = self.ensure_local_mcp();
        let mcp = manager.as_deref().map(mcp_views).unwrap_or_default();

        // A name of one of the MCP connectors is a switch of its own: on is
        // the person saying yes to what it asks, off is taking that back.
        let words: Vec<&str> = args.split_whitespace().collect();
        if let [name, action] = words.as_slice() {
            if let Some(view) = mcp.iter().find(|view| view.name == *name) {
                let Some(on) = parse_action(action) else {
                    return i18n::t_simple(&self.lang, "extras-usage").into_owned();
                };
                let Some(manager) = manager.as_ref() else {
                    return i18n::t_simple(&self.lang, "extras-no-home").into_owned();
                };
                return switch_mcp(&self.lang, manager, &view.name, on);
            }
        }
        extras_command_on(&self.lang, &path, &mcp, args).unwrap_or_else(|message| message)
    }
}

/// Every MCP connector this process has read a card from, by name.
fn mcp_views(manager: &McpConnectionManager) -> Vec<McpConnectorView> {
    let mut names: Vec<String> = manager.cards().into_keys().collect();
    names.sort();
    names
        .into_iter()
        .filter_map(|name| {
            let card = manager.card_of(&name)?;
            let demands = manager.demands_of(&name)?;
            let increases = manager.increases_of(&name);
            let last_error = manager.last_error(&name);
            Some(McpConnectorView {
                name,
                card,
                demands,
                increases,
                last_error,
            })
        })
        .collect()
}

/// `on` records the person's yes to what the connector asks now; `off` takes it
/// back. Both are the file the manager reads, so the next turn sees it.
fn switch_mcp(
    lang: &LanguageIdentifier,
    manager: &McpConnectionManager,
    name: &str,
    on: bool,
) -> String {
    if on {
        match manager.accept(name) {
            Ok(_) => {
                i18n::t(lang, "extras-mcp-accepted", &[("name", &name)]).into_owned()
            }
            Err(error) => error,
        }
    } else {
        match manager.withdraw(name) {
            Ok(()) => {
                i18n::t(lang, "extras-mcp-withdrawn", &[("name", &name)]).into_owned()
            }
            Err(error) => error,
        }
    }
}

/// `args` is what follows the command word. Empty lists the connectors;
/// `<id> on|off` switches one. Both the text to show and the error to show
/// come back as `Ok` / `Err`, and the caller shows either one.
pub(super) fn extras_command_on(
    lang: &LanguageIdentifier,
    path: &Path,
    mcp: &[McpConnectorView],
    args: &str,
) -> Result<String, String> {
    let words: Vec<&str> = args.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok(list_text(lang, &ConnectorsConfig::load_from(path), mcp)),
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

fn list_text(
    lang: &LanguageIdentifier,
    config: &ConnectorsConfig,
    mcp: &[McpConnectorView],
) -> String {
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
    lines.extend(mcp_section(lang, mcp));
    lines.join("\n")
}

/// What the MCP connectors ask of the person, in plain words, under the
/// connectors Blazer ships with. This is the screen the design calls "the
/// enable screen": the yes is given here, and an update that asks for more is
/// named line by line.
fn mcp_section(lang: &LanguageIdentifier, mcp: &[McpConnectorView]) -> Vec<String> {
    if mcp.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        i18n::t_simple(lang, "extras-mcp-title").into_owned(),
        i18n::t_simple(lang, "extras-mcp-hint").into_owned(),
    ];
    let mut local = false;
    for view in mcp {
        let (mark, state_key) = if view.increases.is_empty() {
            ("●", "extras-mcp-state-on")
        } else {
            ("!", "extras-mcp-state-waiting")
        };
        let state = i18n::t_simple(lang, state_key).into_owned();
        let version = view
            .card
            .version
            .clone()
            .unwrap_or_else(|| "?".to_string());
        let id = view
            .card
            .id
            .clone()
            .unwrap_or_else(|| view.name.clone());
        lines.push(
            i18n::t(
                lang,
                "extras-mcp-line",
                &[
                    ("mark", &mark),
                    (
                        "name",
                        &view.card.display_name(&lang.to_string(), &view.name),
                    ),
                    ("id", &id),
                    ("version", &version),
                    ("state", &state),
                ],
            )
            .into_owned(),
        );
        if !view.demands.always_ask.is_empty() {
            let tools = view.demands.always_ask.join(", ");
            lines.push(
                i18n::t(lang, "extras-mcp-asks-always", &[("tools", &tools)]).into_owned(),
            );
        }
        if !view.demands.read_only.is_empty() {
            let tools = view.demands.read_only.join(", ");
            lines.push(
                i18n::t(lang, "extras-mcp-reads-only", &[("tools", &tools)]).into_owned(),
            );
        }
        if !view.demands.untrusted_output.is_empty() {
            let tools = view.demands.untrusted_output.join(", ");
            lines.push(
                i18n::t(lang, "extras-mcp-untrusted", &[("tools", &tools)]).into_owned(),
            );
        }
        if let Some(reason) = &view.last_error {
            lines.push(
                i18n::t(lang, "extras-mcp-last-error", &[("reason", reason)]).into_owned(),
            );
        }
        for demand in &view.increases {
            lines.push(
                i18n::t(
                    lang,
                    "extras-mcp-now-also",
                    &[("what", &demand_of(lang, demand))],
                )
                .into_owned(),
            );
        }
        if matches!(
            view.card.scope,
            blazer_mcp::card::ConnectorScope::Local | blazer_mcp::card::ConnectorScope::Any
        ) {
            local = true;
        }
    }
    if local {
        // Decision of 02-12: in v1 a local connector runs with no jail, and it
        // is said where the person says yes, not only in the documentation.
        lines.push(i18n::t_simple(lang, "extras-mcp-jail").into_owned());
    }
    lines
}

/// One increase, in the person's language.
fn demand_of(lang: &LanguageIdentifier, demand: &Demand) -> String {
    let key = format!("extras-mcp-demand-{}", demand.kind());
    let tool = demand.tool();
    i18n::t(lang, &key, &[("tool", &tool)]).into_owned()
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

        let before = extras_command_on(&es(), &path, &[], "").unwrap();
        assert!(before.contains("○ YouTube (youtube) — off"), "{before}");
        assert!(before.contains("/extras <id> on|off"), "{before}");
        assert!(
            before.contains("Busca vídeos"),
            "description in Spanish: {before}"
        );
        assert!(!path.exists(), "listing must not write the file");

        let message = extras_command_on(&es(), &path, &[], "youtube on").unwrap();
        assert!(message.contains("YouTube encendido"), "{message}");
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));

        let after = extras_command_on(&es(), &path, &[], "").unwrap();
        assert!(after.contains("● YouTube (youtube) — on"), "{after}");

        let message = extras_command_on(&es(), &path, &[], "YouTube apagar").unwrap();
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
        let error = extras_command_on(&es(), &path, &[], "vimeo on").unwrap_err();
        assert!(error.contains("vimeo"), "{error}");
        assert!(error.contains("youtube"), "{error}");
        assert!(!path.exists(), "a bad id must not write the file");
    }

    #[test]
    fn bad_action_or_wrong_arity_is_a_usage_error() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        for args in ["youtube quizas", "youtube", "youtube on extra"] {
            let error = extras_command_on(&es(), &path, &[], args).unwrap_err();
            assert!(error.contains("uso:"), "{args}: {error}");
        }
        assert!(!path.exists());
    }

    fn view(
        name: &str,
        version: &str,
        scope: blazer_mcp::card::ConnectorScope,
        always_ask: &[&str],
        read_only: &[&str],
        increases: Vec<Demand>,
    ) -> McpConnectorView {
        McpConnectorView {
            name: name.to_string(),
            card: ConnectorCard {
                api: 1,
                id: Some(format!("dev.example.{name}")),
                version: Some(version.to_string()),
                name: blazer_mcp::card::Bilingual {
                    es: Some("Correo".to_string()),
                    en: Some("Mail".to_string()),
                },
                scope,
                ..ConnectorCard::default()
            },
            demands: ConnectorDemands {
                id: Some(format!("dev.example.{name}")),
                version: Some(version.to_string()),
                always_ask: always_ask.iter().map(|t| t.to_string()).collect(),
                read_only: read_only.iter().map(|t| t.to_string()).collect(),
                ..ConnectorDemands::default()
            },
            increases,
            last_error: None,
        }
    }

    // Design of 01-12, §3.4, lote 6 task 2: the screen where a connector is
    // switched on says in plain words what it asks, and an update that asks
    // for more is named tool by tool, and it is off until the person says yes.
    #[test]
    fn the_mcp_section_says_what_each_connector_asks_and_what_it_now_asks_beyond_that() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let views = vec![
            view(
                "correo",
                "0.3.0",
                blazer_mcp::card::ConnectorScope::Server,
                &["escribir"],
                &["leer"],
                Vec::new(),
            ),
            view(
                "vivo",
                "0.4.0",
                blazer_mcp::card::ConnectorScope::Local,
                &[],
                &[],
                vec![Demand::AlwaysAsk("mirar".to_string())],
            ),
        ];
        let text = extras_command_on(&es(), &path, &views, "").unwrap();
        assert!(text.contains("Conectores MCP con ficha"), "{text}");
        assert!(
            text.contains("● Correo (dev.example.correo 0.3.0) — encendido"),
            "{text}"
        );
        assert!(text.contains("Pide permiso siempre: escribir"), "{text}");
        assert!(text.contains("solo leen"), "{text}");
        // The second one asks for more: it is marked, the new demand is named,
        // and it says it is off until the person says yes.
        assert!(text.contains("! Correo (dev.example.vivo 0.4.0)"), "{text}");
        assert!(text.contains("pide más de lo que aceptaste"), "{text}");
        assert!(text.contains("Ahora además: mirar pide permiso siempre"), "{text}");
        // Decision of 02-12: no jail in v1, said where the person says yes.
        assert!(text.contains("corre sin jaula"), "{text}");
    }

    // Decision of 03-12: the last error of a connector sits beside its state,
    // because the connector that fails every call is the one the person opens
    // this screen for.
    #[test]
    fn the_mcp_section_shows_the_last_error_beside_the_state() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let mut broken = view(
            "correo",
            "0.3.0",
            blazer_mcp::card::ConnectorScope::Server,
            &[],
            &[],
            Vec::new(),
        );
        broken.last_error = Some("mail_read: the inbox is not reachable".to_string());
        let views = vec![broken];
        let es = extras_command_on(&es(), &path, &views, "").unwrap();
        assert!(
            es.contains("Último error: mail_read: the inbox is not reachable"),
            "{es}"
        );
        let en = extras_command_on(&"en".parse().unwrap(), &path, &views, "").unwrap();
        assert!(
            en.contains("Last error: mail_read: the inbox is not reachable"),
            "{en}"
        );
    }

    #[test]
    fn the_mcp_section_speaks_both_languages() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let views = vec![view(
            "correo",
            "0.3.0",
            blazer_mcp::card::ConnectorScope::Local,
            &["escribir"],
            &[],
            Vec::new(),
        )];
        let en = extras_command_on(&"en".parse().unwrap(), &path, &views, "").unwrap();
        assert!(en.contains("MCP connectors with a card"), "{en}");
        assert!(en.contains("Mail (dev.example.correo 0.3.0) — on"), "{en}");
        assert!(en.contains("Asks every time: escribir"), "{en}");
        assert!(en.contains("runs with no jail"), "{en}");
        let es = extras_command_on(&es(), &path, &views, "").unwrap();
        assert!(es.contains("Correo (dev.example.correo 0.3.0) — encendido"), "{es}");
        assert!(
            !es.contains("Mail (dev.example.correo"),
            "the Spanish name comes first: {es}"
        );
    }

    // A name that is not a connector of any list is still an error that says
    // which ones exist: the MCP ones do not change that.
    #[test]
    fn an_mcp_name_is_not_switched_by_the_native_command_path() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let views = vec![view(
            "correo",
            "0.3.0",
            blazer_mcp::card::ConnectorScope::Server,
            &[],
            &[],
            Vec::new(),
        )];
        let error = extras_command_on(&es(), &path, &views, "correo on").unwrap_err();
        assert!(error.contains("Conector desconocido"), "{error}");
        assert!(!path.exists());
    }
}
