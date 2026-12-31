//! Blazer's own connectors: native tool groups the person switches on and off.
//!
//! The web shows them as «Conectores», the TUI under `/extras`: one registry,
//! two presentations.
//!
//! A connector is a group of Blazer tools for one outside service (YouTube
//! today). Unlike an MCP server the person adds, it ships with Blazer; unlike a
//! core tool it is off until the person turns it on, because every connector
//! that is on costs prompt on every turn.
//!
//! The switches live in `~/.blazer/connectors.json`, one file per host: the
//! TUI's on the person's machine, the server's for the web. They are never
//! synced, same as the generation tiers.
//!
//! Design: `design-notes/diseno/2026-10-02-conectores-y-prompt.md`. A
//! conversation starts with the connectors on at that moment; a change later
//! reaches the agent as a note, never as a new system prompt.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::tools::ToolType;

/// One connector Blazer ships with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connector {
    /// Stable id, used in the config file, the API and the TUI's `/extras`.
    pub id: &'static str,
    /// What the person sees.
    pub name: &'static str,
    /// One line on what it is for, in English (the UIs translate).
    pub description: &'static str,
    /// The tools it brings.
    pub tools: &'static [ToolType],
}

/// Every connector Blazer ships with. A new connector is one entry here.
pub const CONNECTORS: &[Connector] = &[
    Connector {
        id: "youtube",
        name: "YouTube",
        description: "Search videos, read chapters, description links and timestamped transcripts, and grab frames.",
        tools: &[
            ToolType::YoutubeSearch,
            ToolType::YoutubeInspect,
            ToolType::YoutubeFrames,
        ],
    },
    Connector {
        id: "storage",
        name: "Storage / NAS",
        description: "Browse, search, read, stage and manage files across local/mounted NAS, WebDAV and rclone cloud remotes (Drive, OneDrive, Dropbox, S3).",
        tools: &[
            ToolType::StorageRead,
            ToolType::StorageWrite,
        ],
    },
    Connector {
        id: "contacts",
        name: "Contacts",
        description: "Resolve names, aliases, roles and organizations to email addresses (nombre <-> correo) and import/export vCard (.vcf) address books.",
        tools: &[
            ToolType::ContactsRead,
            ToolType::ContactsWrite,
        ],
    },
    Connector {
        id: "github",
        name: "GitHub",
        description: "Inspect repositories, issues, pull requests, diffs, Actions checks and remote files, or create issues, PRs and comments.",
        tools: &[
            ToolType::GithubRead,
            ToolType::GithubWrite,
        ],
    },
    Connector {
        id: "figma",
        name: "Figma",
        description: "Inspect Figma design files, frames, auto-layout, hex color tokens and typography, and export PNG/SVG frames into vision.",
        tools: &[
            ToolType::FigmaInspect,
            ToolType::FigmaExport,
        ],
    },
    Connector {
        id: "mail",
        name: "Mail",
        description: "List, search and read emails and threads (mail hub or local/JMAP store) with untrusted-content protection, and draft or send replies.",
        tools: &[
            ToolType::MailRead,
            ToolType::MailWrite,
        ],
    },
];

/// The connector a tool belongs to, if any.
pub fn connector_of(tool: &ToolType) -> Option<&'static Connector> {
    CONNECTORS.iter().find(|c| c.tools.contains(tool))
}

/// The connector with this id.
pub fn connector_by_id(id: &str) -> Option<&'static Connector> {
    let id = id.trim();
    CONNECTORS
        .iter()
        .find(|c| c.id.eq_ignore_ascii_case(id) || c.name.eq_ignore_ascii_case(id))
}

/// What one of Blazer's own connectors found where it runs, or what it looked
/// for and did not find.
///
/// Decisions of 11-12, questions 26.1 and 26.4: the card of a built-in
/// connector says where it runs — this process, so the person's machine in
/// direct mode and the server when the TUI is linked to one — and what it needs
/// there, including which key it found. The detail is a variable, a file or a
/// command: names that read the same in both languages, so the interface writes
/// the sentence around them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorFound {
    /// Found, and this names the place: `GITHUB_TOKEN`, `yt-dlp`, a file.
    Found(String),
    /// Looked for and not found; this lists the places that were looked at.
    Missing(String),
}

/// Which connectors are on. A connector missing from the file is off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorsConfig {
    #[serde(default)]
    pub enabled: BTreeMap<String, bool>,
    /// The MCP connectors, by the name they have in `mcp.json`.
    ///
    /// A map of its own, not the one above, because an MCP server may be
    /// called `youtube` and the two switches are two different yeses. A name
    /// missing here is off: a server that appears in `mcp.json` tomorrow has
    /// not been accepted by anyone yet.
    #[serde(default)]
    pub mcp: BTreeMap<String, bool>,
}

impl ConnectorsConfig {
    /// `~/.blazer/connectors.json`, or `BLAZER_CONNECTORS_FILE` when set.
    pub fn home_path() -> Option<std::path::PathBuf> {
        if let Some(path) = std::env::var_os("BLAZER_CONNECTORS_FILE").filter(|p| !p.is_empty()) {
            return Some(std::path::PathBuf::from(path));
        }
        Some(crate::machine_guard::blazer_dir().join("connectors.json"))
    }

    /// The switches in `path`; all off when there is no file or it does not parse.
    pub fn load_from(path: &std::path::Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn load() -> Self {
        Self::home_path()
            .map(|p| Self::load_from(&p))
            .unwrap_or_default()
    }

    /// The switches in `path`, migrating a file written before the MCP switch
    /// existed.
    ///
    /// A `connectors.json` with no `mcp` map at all was written by a Blazer
    /// that never asked, so every server configured right now — the ones in
    /// `mcp.json`, and a project's when the cascade brought them — was working
    /// until this lote and is marked on. Reading it under the new rule would
    /// switch them all off in silence, which is the break this migration
    /// exists to avoid.
    ///
    /// The map is written with them, empty or not, so the migration happens
    /// once: from then on the file is read as it is, a server added later is
    /// born off, and a switch the person already flipped is never touched —
    /// a file that carries the map is not migrated at all.
    ///
    /// A file that is there but cannot be read as a JSON object is left alone:
    /// nothing in it says which generation wrote it, and overwriting it would
    /// take away the switches the person does have.
    pub fn load_migrating_mcp_switches(path: &std::path::Path, servers: &[String]) -> Self {
        if !Self::predates_mcp_switches(path) {
            return Self::load_from(path);
        }
        let mut config = Self::load_from(path);
        for server in servers {
            config.set_mcp_enabled(server, true);
        }
        // A file that cannot be written is no reason to hand the agent a
        // connector it can no longer see: the answer stands in memory.
        let _ = config.save_to(path);
        config
    }

    /// Whether the file in `path` was written before the `mcp` map existed:
    /// `true` when it is not there, or when it is a JSON object without an
    /// `mcp` key — an empty map counts as migrated. A file that cannot be read
    /// as an object answers `false`, so it is never overwritten.
    fn predates_mcp_switches(path: &std::path::Path) -> bool {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
        };
        if text.trim().is_empty() {
            return true;
        }
        match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(serde_json::Value::Object(object)) => !object.contains_key("mcp"),
            _ => false,
        }
    }

    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::atomic_write::write_atomically(path, &text)
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::home_path()
            .ok_or_else(|| std::io::Error::other("no HOME to keep connectors.json in"))?;
        self.save_to(&path)
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        self.enabled.get(id).copied().unwrap_or(false)
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) {
        self.enabled.insert(id.to_string(), on);
    }

    /// Whether an MCP connector is on. One the file has never named is off:
    /// the person has not said yes to it.
    pub fn is_mcp_enabled(&self, name: &str) -> bool {
        self.mcp.get(name).copied().unwrap_or(false)
    }

    pub fn set_mcp_enabled(&mut self, name: &str, on: bool) {
        self.mcp.insert(name.to_string(), on);
    }

    /// False only for a tool that belongs to a connector that is off. Tools
    /// outside every connector are not this config's business.
    pub fn allows_tool(&self, tool: &ToolType) -> bool {
        connector_of(tool).is_none_or(|c| self.is_enabled(c.id))
    }
}

/// One tool of an MCP connector, as the mid-conversation note names it.
///
/// The executor is what knows them; this crate only writes the line, so the
/// note about an MCP connector reads like the note about a native one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpToolSummary {
    pub server: String,
    pub tool: String,
    pub description: String,
}

/// The note the agent gets when connectors change mid-conversation, or `None`
/// when nothing it can tell changed. A connector switched on lists its tools
/// with their arguments, because they are not in the system prompt: the note
/// has to be enough to use them.
///
/// `mcp_tools` is the tool list of the MCP connectors as the executor has it
/// now: an MCP connector switched on has no `ToolType` to describe, so its
/// tools come from the server itself. A name that went off is only in
/// `before`, which is why both sides are read.
pub fn describe_connector_changes(
    before: &ConnectorsConfig,
    after: &ConnectorsConfig,
    mcp_tools: &[McpToolSummary],
) -> Option<String> {
    let mut lines = Vec::new();
    for connector in CONNECTORS {
        let was = before.is_enabled(connector.id);
        let is = after.is_enabled(connector.id);
        if was == is {
            continue;
        }
        if is {
            let mut line = format!(
                "Connector {} switched ON by the person. You can call its tools now:",
                connector.name
            );
            for tool in connector.tools {
                line.push_str(&format!(
                    "\n- `{}` ({}): {}",
                    tool.name(),
                    tool.args_hint(),
                    tool.description()
                ));
            }
            lines.push(line);
        } else {
            let names: Vec<String> = connector
                .tools
                .iter()
                .map(|t| format!("`{}`", t.name()))
                .collect();
            lines.push(format!(
                "Connector {} switched OFF by the person. Do not call {}: they will be refused.",
                connector.name,
                names.join(", ")
            ));
        }
    }
    // The MCP connectors are the same registry: switching one is the same
    // news, with the tools its server declares.
    let mut names: Vec<&String> = before.mcp.keys().chain(after.mcp.keys()).collect();
    names.sort();
    names.dedup();
    for name in names {
        let was = before.is_mcp_enabled(name);
        let is = after.is_mcp_enabled(name);
        if was == is {
            continue;
        }
        if is {
            let mut line = format!(
                "MCP connector `{name}` switched ON by the person. You can call its tools now:"
            );
            let mut any = false;
            for tool in mcp_tools.iter().filter(|tool| &tool.server == name) {
                any = true;
                line.push_str(&format!("\n- `{}` ({}): {}", tool.tool, name, tool.description));
            }
            if !any {
                line.push_str(
                    "\n- (it is not connected yet: its tools appear in `tool_search` when it is)",
                );
            }
            lines.push(line);
        } else {
            lines.push(format!(
                "MCP connector `{name}` switched OFF by the person. Do not call its tools: they will be refused. \
                 Tell the person they can switch it on again in Connectors (web settings) or `/extras` (TUI)."
            ));
        }
    }
    (!lines.is_empty()).then(|| format!("[Connectors changed]\n{}", lines.join("\n")))
}

/// What a call to a tool of a switched-off connector answers.
///
/// Names the file the switches were read from: a web deployment and a TUI on
/// the same machine keep separate `connectors.json` (the server's `$HOME` is
/// not the person's), so "it is switched on" and this refusal can both be true.
/// Without the path there was nothing to tell the two apart (03-11).
pub fn disabled_tool_refusal(tool: &ToolType) -> Option<String> {
    let connector = connector_of(tool)?;
    let read_from = ConnectorsConfig::home_path()
        .map(|path| format!(" The switches I read are in {}.", path.display()))
        .unwrap_or_default();
    Some(format!(
        "Error: `{}` belongs to the {} connector, which is switched off.{read_from} \
         Do not retry it; tell the person they can switch it on in Connectors (web settings) or `/extras` (TUI).",
        tool.name(),
        connector.name
    ))
}

/// What a call to a tool of a switched-off MCP connector answers.
///
/// The same rule as [`disabled_tool_refusal`], with the server's name instead
/// of a tool's: an MCP server that has not been switched on is one the person
/// has not accepted yet, and the answer says where the switch is.
pub fn disabled_mcp_refusal(server: &str) -> String {
    let read_from = ConnectorsConfig::home_path()
        .map(|path| format!(" The switches I read are in {}.", path.display()))
        .unwrap_or_default();
    format!(
        "Error: the MCP connector `{server}` is switched off.{read_from} \
         Do not retry it; tell the person they can switch it on in Connectors (web settings) or `/extras` (TUI)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(ids: &[&str]) -> ConnectorsConfig {
        let mut config = ConnectorsConfig::default();
        for id in ids {
            config.set_enabled(id, true);
        }
        config
    }

    #[test]
    fn a_connector_is_off_until_switched_on() {
        let config = ConnectorsConfig::default();
        assert!(!config.is_enabled("youtube"));
        assert!(!config.allows_tool(&ToolType::YoutubeSearch));
        assert!(on(&["youtube"]).allows_tool(&ToolType::YoutubeFrames));
    }

    #[test]
    fn tools_outside_every_connector_are_always_allowed() {
        let config = ConnectorsConfig::default();
        assert!(config.allows_tool(&ToolType::WebSearch));
        assert!(config.allows_tool(&ToolType::ReadFile));
    }

    #[test]
    fn every_connector_tool_maps_back_to_its_connector() {
        for connector in CONNECTORS {
            assert!(!connector.tools.is_empty(), "{} has no tools", connector.id);
            for tool in connector.tools {
                assert_eq!(connector_of(tool).map(|c| c.id), Some(connector.id));
            }
        }
        assert_eq!(connector_by_id("YouTube").map(|c| c.id), Some("youtube"));
        assert!(connector_by_id("nope").is_none());
    }

    #[test]
    fn the_switches_survive_a_save_and_a_missing_file_means_all_off() {
        let dir = std::env::temp_dir().join(format!("blazer-connectors-{}", std::process::id()));
        let path = dir.join("connectors.json");
        assert_eq!(
            ConnectorsConfig::load_from(&path),
            ConnectorsConfig::default()
        );
        on(&["youtube"]).save_to(&path).unwrap();
        assert!(ConnectorsConfig::load_from(&path).is_enabled("youtube"));
        std::fs::write(&path, "not json").unwrap();
        assert!(!ConnectorsConfig::load_from(&path).is_enabled("youtube"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_on_mid_conversation_tells_the_agent_how_to_call_the_tools() {
        let note = describe_connector_changes(&ConnectorsConfig::default(), &on(&["youtube"]), &[])
            .expect("a change makes a note");
        assert!(note.contains("YouTube switched ON"));
        assert!(note.contains("`youtube_inspect`"), "{note}");
        assert!(
            note.contains(ToolType::YoutubeInspect.args_hint()),
            "{note}"
        );
    }

    #[test]
    fn switching_off_mid_conversation_says_the_calls_will_be_refused() {
        let note = describe_connector_changes(&on(&["youtube"]), &ConnectorsConfig::default(), &[])
            .expect("a change makes a note");
        assert!(note.contains("YouTube switched OFF"));
        assert!(note.contains("refused"));
    }

    #[test]
    fn no_change_no_note() {
        assert!(
            describe_connector_changes(&on(&["youtube"]), &on(&["youtube"]), &[]).is_none()
        );
        // A stray id for a connector that does not exist changes nothing.
        assert!(
            describe_connector_changes(&ConnectorsConfig::default(), &on(&["ghost"]), &[])
                .is_none()
        );
    }

    #[test]
    fn the_refusal_names_the_connector_and_where_to_switch_it_on() {
        let refusal = disabled_tool_refusal(&ToolType::YoutubeSearch).unwrap();
        assert!(refusal.contains("YouTube connector"));
        assert!(refusal.contains("switched off"));
        assert!(disabled_tool_refusal(&ToolType::WebSearch).is_none());
    }

    // 03-11: a GitHub connector that was on in the web still answered "switched
    // off". The switches are one file per host, so a refusal that does not say
    // which file it read cannot be told apart from one reading another host's.
    #[test]
    fn the_refusal_names_the_file_it_read_the_switches_from() {
        let _lock = crate::env::test_env::home_lock();
        let path = ConnectorsConfig::home_path().expect("a HOME in tests");
        let refusal = disabled_tool_refusal(&ToolType::GithubRead).unwrap();
        assert!(
            refusal.contains(&path.display().to_string()),
            "the refusal must say which file it read: {refusal}"
        );
    }

    // Lote 4 of the 01-12 design: an MCP connector is a citizen of the same
    // registry as Blazer's own, with the same kind of switch. One that has
    // never been switched is off: a server that appears in `mcp.json` tomorrow
    // has not been accepted by anyone yet.
    #[test]
    fn an_mcp_connector_is_off_until_it_is_switched_on() {
        let config = ConnectorsConfig::default();
        assert!(!config.is_mcp_enabled("correo"));

        let mut switched = config.clone();
        switched.set_mcp_enabled("correo", true);
        assert!(switched.is_mcp_enabled("correo"));
        assert!(!switched.is_mcp_enabled("kicad"), "one name, one switch");

        // The switch is kept in the same file as the others, beside them, so
        // one look tells the whole story.
        let dir = std::env::temp_dir().join(format!("blazer-mcp-switches-{}", std::process::id()));
        let path = dir.join("connectors.json");
        let mut both = on(&["youtube"]);
        both.set_mcp_enabled("correo", true);
        both.save_to(&path).unwrap();
        let read = ConnectorsConfig::load_from(&path);
        assert!(
            read.is_enabled("youtube"),
            "the native switch is still there"
        );
        assert!(read.is_mcp_enabled("correo"), "and so is the MCP one");
        let _ = std::fs::remove_dir_all(&dir);

        // A native connector and an MCP server with the same name are two
        // different things, and so are their switches.
        let mut same_name = ConnectorsConfig::default();
        same_name.set_mcp_enabled("youtube", true);
        assert!(!same_name.is_enabled("youtube"));
    }

    #[test]
    fn the_mcp_refusal_names_the_server_and_where_to_switch_it_on() {
        let refusal = disabled_mcp_refusal("correo");
        assert!(refusal.contains("`correo`"), "{refusal}");
        assert!(refusal.contains("switched off"), "{refusal}");
        assert!(refusal.contains("Connectors"), "{refusal}");
    }

    /// A directory of this test's own, so two runs of the suite do not meet.
    fn migration_dir(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "blazer-mcp-migration-{}-{name}",
            std::process::id()
        ))
    }

    // Lote 49b: a `connectors.json` written before the MCP switch existed has
    // no `mcp` map at all. Every server configured at that moment was working
    // until the upgrade, so the first read keeps them on instead of switching
    // them off in silence, and writes the map so it happens once.
    #[test]
    fn a_file_from_before_the_mcp_switch_keeps_what_was_working_on() {
        let dir = migration_dir("pre-lote");
        let path = dir.join("connectors.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"enabled":{"youtube":true}}"#).unwrap();

        let config = ConnectorsConfig::load_migrating_mcp_switches(
            &path,
            &["correo".to_string(), "kicad".to_string()],
        );
        assert!(config.is_mcp_enabled("correo"), "{config:?}");
        assert!(config.is_mcp_enabled("kicad"), "{config:?}");
        assert!(config.is_enabled("youtube"), "the native switch survives");

        let saved = ConnectorsConfig::load_from(&path);
        assert!(saved.is_mcp_enabled("correo"), "written: {saved:?}");
        assert!(saved.is_enabled("youtube"), "written: {saved:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The map is the mark of a file written after the switch. Empty counts:
    // the migration does not happen again, and nothing the person decided is
    // overwritten.
    #[test]
    fn a_file_that_already_has_the_map_is_read_as_it_is() {
        let dir = migration_dir("already-migrated");
        let path = dir.join("connectors.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, r#"{"mcp":{}}"#).unwrap();
        let config = ConnectorsConfig::load_migrating_mcp_switches(&path, &["correo".to_string()]);
        assert!(!config.is_mcp_enabled("correo"), "an empty map turns nothing on");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"mcp":{}}"#,
            "and the file is not rewritten"
        );

        std::fs::write(&path, r#"{"mcp":{"correo":false}}"#).unwrap();
        let config = ConnectorsConfig::load_migrating_mcp_switches(&path, &["correo".to_string()]);
        assert!(!config.is_mcp_enabled("correo"), "the person said no");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"mcp":{"correo":false}}"#,
            "and the no is not overwritten"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fresh_install_gets_an_empty_map_and_switches_nothing_on() {
        let dir = migration_dir("fresh");
        let path = dir.join("connectors.json");

        let config = ConnectorsConfig::load_migrating_mcp_switches(&path, &[]);
        assert_eq!(config, ConnectorsConfig::default());
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("\"mcp\""), "the empty map is written: {saved}");

        // Which is what makes tomorrow's server off: the map, even empty, is
        // the mark of an installation that came after the switch.
        let later = ConnectorsConfig::load_migrating_mcp_switches(&path, &["nuevo".to_string()]);
        assert!(!later.is_mcp_enabled("nuevo"), "{later:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A file nobody can read says nothing about which generation wrote it, and
    // overwriting it would take away the switches the person does have.
    #[test]
    fn a_file_that_does_not_parse_is_left_alone() {
        let dir = migration_dir("broken");
        let path = dir.join("connectors.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "not json").unwrap();

        let config = ConnectorsConfig::load_migrating_mcp_switches(&path, &["correo".to_string()]);
        assert!(!config.is_mcp_enabled("correo"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The switches are kept where `blazer_dir()` says, and nowhere else: the
    /// path used to be built here with `home_dir().join(".blazer")`, which in a
    /// build under test was the person's file. The Windows answer (`HOME`
    /// unset, the folder in `USERPROFILE`) is `env::home_dir()`'s, and that is
    /// where it is tested (`userprofile_answers_when_there_is_no_home`):
    /// the switches no longer resolve a home of their own.
    #[test]
    fn the_switches_are_kept_where_blazer_dir_says() {
        let _lock = crate::env::test_env::home_lock();
        assert_eq!(
            ConnectorsConfig::home_path(),
            Some(crate::machine_guard::blazer_dir().join("connectors.json"))
        );
    }

    /// Two writers, one file: the TUI and the server on the same host, or two
    /// tests that landed in one directory. Both wrote through the same
    /// `connectors.json.part`, so one rename took the other's file away and the
    /// loser answered `NotFound` — the switch the person had just made, lost.
    #[test]
    fn a_save_does_not_lose_to_another_writer_of_the_same_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("connectors.json");
        let writers: Vec<_> = (0..8)
            .map(|writer| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut config = ConnectorsConfig::default();
                    for round in 0..200 {
                        config.set_mcp_enabled(&format!("writer-{writer}-{round}"), true);
                        config
                            .save_to(&path)
                            .expect("a save may not lose to another writer");
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        serde_json::from_str::<ConnectorsConfig>(&text).expect("the file is whole");
    }
}
