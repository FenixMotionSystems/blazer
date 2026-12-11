//! `/extras` (also `/conectores`, `/connectors`) is the TUI's Connectors
//! screen: **one list** of the connectors Blazer ships with and the MCP ones,
//! each saying where it lives, whether it is on, what it asks (when it carries
//! a card) and its switch. Switching one writes `~/.blazer/connectors.json`;
//! the agents re-read that file every turn, so the TUI only has to read and
//! write it.
//!
//! Lote 4 of the 01-12 design, task 2: the MCP section the lote 47 added as a
//! block of its own is this same list now. What the lote 47 did is not lost: a
//! connector switched on is the person's yes to what its card asks, and a
//! version that asks for more is marked, named line by line and off until the
//! person says yes again.

use super::App;
use crate::server_mcp::{ConnectorState, ServerConnector};
use crate::tui::i18n;
use blazer_common::connectors::{connector_by_id, ConnectorsConfig, CONNECTORS};
use blazer_mcp::asks::{ConnectorDemands, Demand};
use blazer_mcp::card::ConnectorCard;
use blazer_mcp::{McpConnectionManager, McpOrigin, McpServerStatus};
use std::path::Path;
use unic_langid::LanguageIdentifier;

/// One MCP connector as the screen shows it: what its card says when it has
/// one, what it asks now, what it already has a yes for, and where it lives.
pub(super) struct McpConnectorView {
    pub name: String,
    pub card: Option<ConnectorCard>,
    pub demands: Option<ConnectorDemands>,
    pub increases: Vec<Demand>,
    pub origin: McpOrigin,
    /// Connected, connecting or down. A switched-off one is not asked: the
    /// switch decides first.
    pub state: ConnectorState,
    pub switch_on: bool,
    pub tools: Vec<String>,
    /// The server's own connectors are switched in the web: their switch is on
    /// the other machine, and this screen says so instead of pretending.
    pub switchable: bool,
    /// The last call it failed, as `tool: reason`. A connector can be on and
    /// still fail every call, and this is the line that says why (03-12).
    pub last_error: Option<String>,
}

impl McpConnectorView {
    /// Waiting for a yes to something new: off, whatever the switch says.
    pub(super) fn parked(&self) -> bool {
        self.switch_on && !self.increases.is_empty()
    }
}

impl App {
    pub(super) fn extras_command(&mut self, args: &str) -> String {
        let Some(path) = ConnectorsConfig::home_path() else {
            return i18n::t_simple(&self.lang, "extras-no-home").into_owned();
        };
        let manager = self.ensure_local_mcp();
        let mut mcp = manager
            .as_deref()
            .map(mcp_views)
            .unwrap_or_default();
        mcp.extend(server_views(self.server_mcp.as_deref()));

        // A name of one of the MCP connectors is a switch of its own; a native
        // id wins when both are called the same, because that is Blazer's own
        // name and the list shows the MCP one beside it.
        let words: Vec<&str> = args.split_whitespace().collect();
        if let [name, action] = words.as_slice() {
            let native = connector_by_id(name).is_some();
            if !native {
                if let Some(view) = mcp.iter().find(|view| view.name == *name) {
                    let Some(on) = parse_action(action) else {
                        return i18n::t_simple(&self.lang, "extras-usage").into_owned();
                    };
                    if !view.switchable {
                        return i18n::t(&self.lang, "extras-mcp-on-the-server", &[("name", name)])
                            .into_owned();
                    }
                    let answer = switch_mcp(&self.lang, &path, view, on);
                    // Saying yes to what the card asks is part of switching it
                    // on (lote 6, task 2): the acceptance travels with the switch.
                    if on {
                        if let Some(manager) = manager.as_ref() {
                            let _ = manager.accept(name);
                        }
                    }
                    return answer;
                }
            }
        }
        extras_command_on_where(&self.lang, &path, &mcp, args, self.native_runs_on())
            .unwrap_or_else(|message| message)
    }

    /// Where the connectors Blazer ships with run for the session in front:
    /// here, or on the server when this TUI is connected to one. Decision of
    /// 11-12, question 26.1.
    fn native_runs_on(&self) -> RunsOn {
        if Self::resolved_connection_mode() == "server" {
            RunsOn::Server
        } else {
            RunsOn::Here
        }
    }
}

/// Every MCP connector this process knows, by name: this machine's, with the
/// project's among them, and how they are doing.
///
/// The switch is the manager's answer, not the file's: that read is the one
/// that migrates a `connectors.json` from before the MCP switch (lote 49b), so
/// this screen and the agent never disagree about what is on.
fn mcp_views(manager: &McpConnectionManager) -> Vec<McpConnectorView> {
    let mut names = manager.server_names();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let state = match manager.server_status(&name) {
                Some(McpServerStatus::Connected { .. }) => ConnectorState::Up,
                Some(McpServerStatus::Connecting) | Some(McpServerStatus::Failed { .. }) => {
                    ConnectorState::Waiting
                }
                _ => ConnectorState::Down,
            };
            McpConnectorView {
                card: manager.card_of(&name),
                demands: manager.demands_of(&name),
                increases: manager.increases_of(&name),
                origin: manager.origin_of(&name),
                state,
                switch_on: manager.is_switched_on(&name),
                tools: manager.tool_names_of(&name),
                switchable: true,
                last_error: manager.last_error(&name),
                name,
            }
        })
        .collect()
}

/// The connectors the server owns, as it published them to this TUI. Their
/// switch lives in the server's `connectors.json`, so this screen names them
/// and says where to switch them.
fn server_views(catalog: Option<&crate::server_mcp::ServerMcpCatalog>) -> Vec<McpConnectorView> {
    catalog
        .map(|catalog| {
            catalog
                .connectors()
                .into_iter()
                .map(|connector: ServerConnector| McpConnectorView {
                    card: None,
                    demands: None,
                    increases: Vec::new(),
                    origin: McpOrigin::Server,
                    state: connector.state,
                    switch_on: true,
                    tools: connector
                        .tools
                        .iter()
                        .map(|tool| tool.tool_name.clone())
                        .collect(),
                    switchable: false,
                    last_error: None,
                    name: connector.name,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `on` writes the switch and, in the file, the yes to what the connector asks
/// now; `off` takes the switch away. The caller records the acceptance, because
/// that is the manager's file and the manager is the one that knows the card.
fn switch_mcp(
    lang: &LanguageIdentifier,
    path: &Path,
    view: &McpConnectorView,
    on: bool,
) -> String {
    let mut config = ConnectorsConfig::load_from(path);
    config.set_mcp_enabled(&view.name, on);
    match config.save_to(path) {
        Ok(()) => {
            let key = if on {
                "extras-mcp-accepted"
            } else {
                "extras-mcp-withdrawn"
            };
            i18n::t(lang, key, &[("name", &view.name)]).into_owned()
        }
        Err(error) => i18n::t(
            lang,
            "extras-save-failed",
            &[("path", &path.display()), ("error", &error)],
        )
        .into_owned(),
    }
}

pub(super) fn extras_command_on(
    lang: &LanguageIdentifier,
    path: &Path,
    mcp: &[McpConnectorView],
    args: &str,
) -> Result<String, String> {
    extras_command_on_where(lang, path, mcp, args, RunsOn::Here)
}

/// Where Blazer's own connectors run, from the point of view of the process
/// drawing the list: this machine in direct mode, the server when the TUI is
/// connected to one (AGENTS.md, the one exception). Decision of 11-12,
/// question 26.1: the card says it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RunsOn {
    Here,
    Server,
}

/// `args` is what follows the command word. Empty lists the connectors;
/// `<id|nombre> on|off` switches one. Both the text to show and the error to
/// show come back as `Ok` / `Err`, and the caller shows either one.
pub(super) fn extras_command_on_where(
    lang: &LanguageIdentifier,
    path: &Path,
    mcp: &[McpConnectorView],
    args: &str,
    runs_on: RunsOn,
) -> Result<String, String> {
    let words: Vec<&str> = args.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok(list_text(
            lang,
            &ConnectorsConfig::load_from(path),
            mcp,
            runs_on,
        )),
        [id, action] => {
            if let Some(connector) = connector_by_id(id) {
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
                return Ok(i18n::t(lang, key, &[("name", &connector.name)]).into_owned());
            }
            let Some(view) = mcp.iter().find(|view| view.name == *id) else {
                return Err(unknown_id_text(lang, id, mcp));
            };
            let Some(on) = parse_action(action) else {
                return Err(i18n::t_simple(lang, "extras-usage").into_owned());
            };
            if !view.switchable {
                return Ok(i18n::t(lang, "extras-mcp-on-the-server", &[("name", id)]).into_owned());
            }
            Ok(switch_mcp(lang, path, view, on))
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

/// The origin, in the person's language.
fn origin_text(lang: &LanguageIdentifier, origin: McpOrigin) -> String {
    let key = match origin {
        McpOrigin::Local => "extras-origin-local",
        McpOrigin::Project => "extras-origin-project",
        McpOrigin::Server => "extras-origin-server",
    };
    i18n::t_simple(lang, key).into_owned()
}

/// One row's state: the switch first, then what the connector is doing.
fn state_text(view: &McpConnectorView) -> (String, &'static str) {
    if !view.switch_on {
        return ("○".to_string(), "extras-state-off");
    }
    if view.parked() {
        return ("!".to_string(), "extras-mcp-state-waiting");
    }
    match view.state {
        ConnectorState::Up => ("●".to_string(), "extras-mcp-state-on"),
        ConnectorState::Waiting => ("…".to_string(), "extras-state-waiting"),
        ConnectorState::Down => ("×".to_string(), "extras-state-down"),
    }
}

fn list_text(
    lang: &LanguageIdentifier,
    config: &ConnectorsConfig,
    mcp: &[McpConnectorView],
    runs_on: RunsOn,
) -> String {
    let mut lines = Vec::new();
    for connector in CONNECTORS {
        let (mark, state_key) = if config.is_enabled(connector.id) {
            ("●", "extras-state-on")
        } else {
            ("○", "extras-state-off")
        };
        let state = i18n::t_simple(lang, state_key).into_owned();
        let origin = i18n::t_simple(lang, "extras-origin-native").into_owned();
        lines.push(
            i18n::t(
                lang,
                "extras-line",
                &[
                    ("mark", &mark),
                    ("name", &connector.name),
                    ("id", &connector.id),
                    ("origin", &origin),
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
        // Decisions of 11-12, questions 26.1 and 26.4: where this connector
        // runs, what it needs there, and which of those it found.
        lines.push(native_facts(lang, connector, runs_on));
        // Question 27.3: Figma's own MCP does not connect today, and the card
        // says so with the ways out the lote 43 tried.
        if connector.id == "figma" {
            lines.push(i18n::t_simple(lang, "extras-figma-mcp").into_owned());
        }
    }
    if !blazer_core::EXTRAS_COMPILED {
        lines.push(i18n::t_simple(lang, "extras-unavailable").into_owned());
    }
    lines.push(i18n::t_simple(lang, "extras-hint").into_owned());
    lines.extend(mcp_rows(lang, mcp));
    lines.join("\n")
}

/// One of Blazer's own connectors, said in the person's language: where it runs
/// — this machine in direct mode, the server when the TUI is linked to one —
/// what it needs there, and what it found of that (the key, the file, the
/// helper binaries) or what is missing.
fn native_facts(
    lang: &LanguageIdentifier,
    connector: &blazer_common::connectors::Connector,
    runs_on: RunsOn,
) -> String {
    let where_key = match runs_on {
        RunsOn::Here => "extras-native-where-here",
        RunsOn::Server => "extras-native-where-server",
    };
    let needs_key = format!("extras-needs-{}", connector.id);
    let needs = i18n::t_simple(lang, &needs_key);
    let needs = i18n::t(lang, "extras-native-needs", &[("needs", &needs)]).into_owned();
    let key = match blazer_core::connector_found(connector.id) {
        Some(blazer_common::connectors::ConnectorFound::Found(detail)) => {
            i18n::t(lang, "extras-native-found", &[("detail", &detail)]).into_owned()
        }
        Some(blazer_common::connectors::ConnectorFound::Missing(detail)) => {
            i18n::t(lang, "extras-native-missing", &[("detail", &detail)]).into_owned()
        }
        None => i18n::t_simple(lang, "extras-unavailable").into_owned(),
    };
    let where_it_runs = i18n::t_simple(lang, where_key);
    format!("  {where_it_runs} · {needs} · {key}")
}

/// The MCP connectors, in the same list and with the same words, under
/// Blazer's own.
fn mcp_rows(lang: &LanguageIdentifier, mcp: &[McpConnectorView]) -> Vec<String> {
    if mcp.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut local = false;
    for view in mcp {
        let (mark, state_key) = state_text(view);
        let state = i18n::t_simple(lang, state_key).into_owned();
        let origin = origin_text(lang, view.origin);
        let version = view
            .card
            .as_ref()
            .and_then(|card| card.version.clone())
            .unwrap_or_else(|| "?".to_string());
        let id = view
            .card
            .as_ref()
            .and_then(|card| card.id.clone())
            .unwrap_or_else(|| view.name.clone());
        let name = match view.card.as_ref() {
            Some(card) => card.display_name(&lang.to_string(), &view.name),
            None => view.name.as_str(),
        };
        lines.push(
            i18n::t(
                lang,
                "extras-mcp-line",
                &[
                    ("mark", &mark),
                    ("name", &name),
                    ("id", &id),
                    ("version", &version),
                    ("origin", &origin),
                    ("state", &state),
                ],
            )
            .into_owned(),
        );
        if !view.switchable {
            lines.push(
                i18n::t(lang, "extras-mcp-on-the-server", &[("name", &view.name)]).into_owned(),
            );
        }
        if let Some(demands) = view.demands.as_ref() {
            if !demands.always_ask.is_empty() {
                let tools = demands.always_ask.join(", ");
                lines.push(
                    i18n::t(lang, "extras-mcp-asks-always", &[("tools", &tools)]).into_owned(),
                );
            }
            if !demands.read_only.is_empty() {
                let tools = demands.read_only.join(", ");
                lines.push(
                    i18n::t(lang, "extras-mcp-reads-only", &[("tools", &tools)]).into_owned(),
                );
            }
            if !demands.untrusted_output.is_empty() {
                let tools = demands.untrusted_output.join(", ");
                lines.push(i18n::t(lang, "extras-mcp-untrusted", &[("tools", &tools)]).into_owned());
            }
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
        if !view.tools.is_empty() {
            let tools = view.tools.join(", ");
            lines.push(i18n::t(lang, "extras-mcp-tools", &[("tools", &tools)]).into_owned());
        }
        if matches!(
            view.card.as_ref().map(|card| card.scope),
            Some(blazer_mcp::card::ConnectorScope::Local | blazer_mcp::card::ConnectorScope::Any)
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

fn unknown_id_text(lang: &LanguageIdentifier, id: &str, mcp: &[McpConnectorView]) -> String {
    let mut ids: Vec<&str> = CONNECTORS.iter().map(|c| c.id).collect();
    ids.extend(mcp.iter().map(|view| view.name.as_str()));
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
        assert!(
            before.contains("○ YouTube (youtube) · de Blazer · off"),
            "{before}"
        );
        assert!(before.contains("/extras <id|nombre> on|off"), "{before}");
        assert!(
            before.contains("Busca vídeos"),
            "description in Spanish: {before}"
        );
        assert!(!path.exists(), "listing must not write the file");

        let message = extras_command_on(&es(), &path, &[], "youtube on").unwrap();
        assert!(message.contains("YouTube encendido"), "{message}");
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));

        let after = extras_command_on(&es(), &path, &[], "").unwrap();
        assert!(
            after.contains("● YouTube (youtube) · de Blazer · on"),
            "{after}"
        );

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

    /// Decisions of 11-12, questions 26.1, 26.4 and 27.3: each of Blazer's own
    /// connectors says where it runs — here in direct mode, the server when the
    /// TUI is linked to one — what it needs there and which of those it found;
    /// and Figma's card says that its own MCP does not connect today.
    #[test]
    fn a_native_connector_says_where_it_runs_and_what_it_found() {
        let _home = crate::tui::test_env::HomeGuard::new();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");

        let here = extras_command_on_where(&es(), &path, &[], "", RunsOn::Here).unwrap();
        assert!(here.contains("Corre en tu equipo (modo directo)"), "{here}");
        assert!(
            here.contains("necesita un token personal de Figma"),
            "{here}"
        );
        // The guarded home has no address book: that is what it says it lacks.
        assert!(here.contains("le falta"), "{here}");
        assert!(here.contains("contacts.json"), "{here}");

        let server = extras_command_on_where(&es(), &path, &[], "", RunsOn::Server).unwrap();
        assert!(
            server.contains("Corre en el servidor (la TUI va por servidor)"),
            "{server}"
        );

        // The Figma note travels with Figma's card and nowhere else.
        assert!(here.contains("Su MCP hoy no conecta"), "{here}");
        assert!(here.contains("http://127.0.0.1:3845/mcp"), "{here}");
        assert_eq!(
            here.matches("Su MCP hoy no conecta").count(),
            1,
            "the note is said once, on Figma's row: {here}"
        );

        // Both languages, because both files carry every new line.
        let en = extras_command_on_where(
            &"en".parse().unwrap(),
            &path,
            &[],
            "",
            RunsOn::Here,
        )
        .unwrap();
        assert!(en.contains("Runs on your machine (direct mode)"), "{en}");
        assert!(en.contains("needs a Figma personal access token"), "{en}");
        assert!(en.contains("Its MCP does not connect today"), "{en}");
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
            card: Some(ConnectorCard {
                api: 1,
                id: Some(format!("dev.example.{name}")),
                version: Some(version.to_string()),
                name: blazer_mcp::card::Bilingual {
                    es: Some("Correo".to_string()),
                    en: Some("Mail".to_string()),
                },
                scope,
                ..ConnectorCard::default()
            }),
            demands: Some(ConnectorDemands {
                id: Some(format!("dev.example.{name}")),
                version: Some(version.to_string()),
                always_ask: always_ask.iter().map(|t| t.to_string()).collect(),
                read_only: read_only.iter().map(|t| t.to_string()).collect(),
                ..ConnectorDemands::default()
            }),
            increases,
            origin: McpOrigin::Local,
            state: ConnectorState::Up,
            switch_on: false,
            tools: vec!["leer".to_string(), "escribir".to_string()],
            switchable: true,
            last_error: None,
        }
    }

    fn switched_on(mut view: McpConnectorView) -> McpConnectorView {
        view.switch_on = true;
        view
    }

    // Design of 01-12, lote 4 task 2: one list. Blazer's own connectors and the
    // MCP ones are rows of the same list, each saying where it lives and
    // whether it is on; the card of an MCP one rides with its row.
    #[test]
    fn the_list_carries_both_kinds_with_where_each_one_lives() {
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
            McpConnectorView {
                origin: McpOrigin::Project,
                state: ConnectorState::Down,
                ..switched_on(view(
                    "kicad",
                    "0.1.0",
                    blazer_mcp::card::ConnectorScope::Local,
                    &[],
                    &[],
                    Vec::new(),
                ))
            },
        ];
        let text = extras_command_on(&es(), &path, &views, "").unwrap();
        // The same list: Blazer's own first, then the MCP ones, no second title.
        assert!(
            text.contains("○ YouTube (youtube) · de Blazer · off"),
            "{text}"
        );
        assert!(
            text.contains("○ Correo (dev.example.correo 0.3.0) · MCP local · off"),
            "{text}"
        );
        assert!(
            text.contains("× Correo (dev.example.kicad 0.1.0) · MCP del proyecto · caído"),
            "{text}"
        );
        assert!(
            !text.contains("Conectores MCP con ficha"),
            "one list: {text}"
        );
        // Its card still says what it asks, and what it can do.
        assert!(text.contains("Pide permiso siempre: escribir"), "{text}");
        assert!(text.contains("solo leen"), "{text}");
        assert!(text.contains("Herramientas: leer, escribir"), "{text}");
        assert!(!path.exists(), "listing must not write the file");
    }

    #[test]
    fn a_parked_connector_says_it_waits_for_a_yes_and_is_not_on() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let parked = switched_on(view(
            "vivo",
            "0.4.0",
            blazer_mcp::card::ConnectorScope::Local,
            &[],
            &[],
            vec![Demand::AlwaysAsk("mirar".to_string())],
        ));
        let text = extras_command_on(&es(), &path, &[parked], "").unwrap();
        assert!(
            text.contains(
                "! Correo (dev.example.vivo 0.4.0) · MCP local · pide más de lo que aceptaste"
            ),
            "{text}"
        );
        assert!(
            text.contains("Ahora además: mirar pide permiso siempre"),
            "{text}"
        );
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
    fn switching_an_mcp_connector_writes_its_switch_beside_the_others() {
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

        let message = extras_command_on(&es(), &path, &views, "correo on").unwrap();
        assert!(message.contains("le has dicho que sí"), "{message}");
        assert!(ConnectorsConfig::load_from(&path).is_mcp_enabled("correo"));

        // The native switch and the MCP one live in the same file.
        extras_command_on(&es(), &path, &views, "youtube on").unwrap();
        let config = ConnectorsConfig::load_from(&path);
        assert!(config.is_enabled("youtube"));
        assert!(config.is_mcp_enabled("correo"));

        let message = extras_command_on(&es(), &path, &views, "correo off").unwrap();
        assert!(message.contains("le has retirado el sí"), "{message}");
        assert!(!ConnectorsConfig::load_from(&path).is_mcp_enabled("correo"));
    }

    #[test]
    fn the_list_speaks_both_languages() {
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
        assert!(
            en.contains("○ Mail (dev.example.correo 0.3.0) · MCP on this machine · off"),
            "{en}"
        );
        assert!(en.contains("Asks every time: escribir"), "{en}");
        assert!(en.contains("runs with no jail"), "{en}");
        let es = extras_command_on(&es(), &path, &views, "").unwrap();
        assert!(
            es.contains("○ Correo (dev.example.correo 0.3.0) · MCP local · off"),
            "{es}"
        );
        assert!(
            !es.contains("Mail (dev.example.correo"),
            "the Spanish name comes first: {es}"
        );
    }

    // A name that is Blazer's own is switched as such even when an MCP server
    // is called the same: the list shows both, and the order is the list's.
    #[test]
    fn a_native_id_wins_over_an_mcp_of_the_same_name() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let views = vec![view(
            "youtube",
            "0.1.0",
            blazer_mcp::card::ConnectorScope::Server,
            &[],
            &[],
            Vec::new(),
        )];
        extras_command_on(&es(), &path, &views, "youtube on").unwrap();
        let config = ConnectorsConfig::load_from(&path);
        assert!(config.is_enabled("youtube"), "the native switch was written");
        assert!(!config.is_mcp_enabled("youtube"), "and the MCP one was not");
    }

    // The switch of a server connector lives on the server: this screen names
    // it and says where to move it instead of writing a file that is not its.
    #[test]
    fn a_connector_of_the_server_says_where_to_switch_it() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let mut server_view = view(
            "correo",
            "0.3.0",
            blazer_mcp::card::ConnectorScope::Server,
            &[],
            &[],
            Vec::new(),
        );
        server_view.switchable = false;
        server_view.origin = McpOrigin::Server;
        server_view.switch_on = true;

        let text = extras_command_on(&es(), &path, &[server_view], "").unwrap();
        assert!(text.contains("MCP del servidor"), "{text}");
        assert!(text.contains("Se enciende en la web"), "{text}");
        // Without its row there is no name to switch, and nothing is written.
        let error = extras_command_on(&es(), &path, &[], "correo off").unwrap_err();
        assert!(error.contains("correo"), "the name is listed: {error}");
        assert!(!path.exists(), "nothing was written");
    }

    fn mcp_server(name: &str) -> blazer_mcp::McpServerConfig {
        blazer_mcp::McpServerConfig {
            name: name.to_string(),
            server_type: "stdio".to_string(),
            url: None,
            command: Some(name.to_string()),
            args: Vec::new(),
            env: Default::default(),
            headers: Default::default(),
            bearer_token_env: None,
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        }
    }

    // Lote 49b: a `connectors.json` written before the MCP switch existed has
    // no `mcp` map, and the server was working until the upgrade. The list asks
    // the manager, so it says on — the same answer the agent gets — instead of
    // showing off what the manager still offers.
    #[test]
    fn an_mcp_that_worked_before_the_switch_is_still_on_in_the_list() {
        let dir = TempDir::new().unwrap();
        let switches = dir.path().join("connectors.json");
        std::fs::write(&switches, r#"{"enabled":{"youtube":true}}"#).unwrap();

        let manager = McpConnectionManager::new(std::collections::HashMap::from([(
            "correo".to_string(),
            mcp_server("correo"),
        )]));
        manager.set_connectors_path(Some(switches.clone()));

        let views = mcp_views(&manager);
        assert_eq!(views.len(), 1);
        assert!(views[0].switch_on, "on before the lote, on in the list");
        assert!(
            ConnectorsConfig::load_from(&switches).is_mcp_enabled("correo"),
            "and the file says so now"
        );
        assert!(
            ConnectorsConfig::load_from(&switches).is_enabled("youtube"),
            "the native switch is untouched"
        );
    }
}
