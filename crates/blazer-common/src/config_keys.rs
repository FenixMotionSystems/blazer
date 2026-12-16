//! The closed list of Blazer's own settings: what the agent may touch, where
//! each one lives, and when it takes effect.
//!
//! This module is a table and nothing else. The tool that reads it
//! (`read_config`) and the one that writes it (`set_config`) are in
//! `blazer-core`; the surface that knows where a file is today is a desk
//! (`blazer-client`, `blazer-server`). What is here is the answer to «¿es esta
//! una clave que existe?», which has to be the same answer in the TUI, in the
//! server and in the web panel, so it lives in the crate all three share.
//!
//! Three rules come from
//! `intern/diseno/2026-12-07-agente-configura-blazer.md` §2.3 and §2.4:
//!
//! * **The list is closed.** A key that is not a row here is not written by the
//!   agent: the answer names the file to edit by hand instead. That is the
//!   whole point — a tool that edits a TOML file is a tool that can break an
//!   installation, and a table of the keys that cannot break it is cheaper than
//!   a model that is trusted with the file.
//! * **`Gate::Never` rows are in the table and never in the answer.** They are
//!   here so the refusal can say *why* ("that is a credential", "that loosens
//!   the permissions"), and so the next person adding a key sees them. A
//!   `Never` key does not appear in `read_config` and is refused without a
//!   question: there is nothing to approve because there is nothing to do.
//! * **A credential is never read, not even the value of a key that is not
//!   one.** [`redact`] is the net under that: a value that looks like a token
//!   comes out as `<redacted>`. The rule itself is that no `Asks` row is a
//!   credential, which is what §2.4 asks for.

/// What a key's value may be.
///
/// The reader does not validate with this — a value the file holds is reported
/// as it is. The writer does, before it saves: `config-bad-value` in the
/// interface names what the key takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// A whole number, never negative (a window, a budget of tokens).
    U32,
    /// Free text, with no rule of its own: a provider id, a model name.
    Text,
    /// One of a fixed set of words.
    OneOf(&'static [&'static str]),
    /// A theme name. The catalogue lives in the client (`theme.rs`), so what is
    /// valid is the catalogue in force, not a list frozen here — `latte` is
    /// shipped, `themes/mine.toml` is not, and both are themes.
    Theme,
    /// A permission rule, in the syntax `permission_rules::validate_rule`
    /// reads (`web_fetch`, `bash(git push*)`).
    Rule,
    /// A block of settings, written as a JSON object and validated by the
    /// reader that loads the file it lives in (lote 135d).
    ///
    /// The registry cannot know what a `modelSampling` block or one MCP server
    /// takes — the sampling knobs are `sampling::ModelSampling`, a variant's
    /// rules are `variants::validate`, a server's transport is validated when
    /// it is written — so it says «an object» and the desk re-reads the
    /// result with the same reader the application uses at start-up. That is
    /// the whole point of the writer's last step: a value this row accepts and
    /// the file refuses is never written.
    Json,
}

/// The file a key lives in.
///
/// One row says *what* key it is; the desk of the surface says where that file
/// is today. `[connection] model_context_sizes` is the clearest case: in direct
/// mode it is the person's `client.toml`, and in server mode the same number is
/// the server's `providers.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    /// `client.toml`: the `blazer-client.toml` in force, else `~/.blazer`.
    ClientToml,
    /// The server's `providers.json`.
    ProvidersStore,
    /// The server's TOML — `blazer-server.toml` or `~/.blazer/config.toml`.
    /// Nothing writes it from a chat; it is here to say where a refused key
    /// lives.
    ServerToml,
    /// `[agents.<name>]` of the same server TOML. The `/agents` modal writes it,
    /// so this one *is* written by a surface — and the server sees a new
    /// profile only when it restarts.
    AgentsToml,
    /// A small JSON store beside `providers.json`, each with its own writer.
    Store(StoreId),
    /// `permissions.json` (user and project).
    Permissions,
    /// `connectors.json`.
    Connectors,
    /// `mcp.json`.
    Mcp,
    /// `auth.json` — the credentials themselves. No key here is ever written.
    AuthStore,
}

impl Home {
    /// The file as the answer names it. The desk adds the path when it has one.
    pub fn file(self) -> &'static str {
        match self {
            Home::ClientToml => "client.toml",
            Home::ProvidersStore => "providers.json",
            Home::ServerToml => "blazer-server.toml",
            Home::AgentsToml => "[agents.*] in blazer-server.toml",
            Home::Store(store) => store.file(),
            Home::Permissions => "permissions.json",
            Home::Connectors => "connectors.json",
            Home::Mcp => "mcp.json",
            Home::AuthStore => "auth.json",
        }
    }
}

/// The stores the server owns, each with its endpoint and its own file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreId {
    Coauthor,
    Skills,
    Research,
}

impl StoreId {
    pub fn file(self) -> &'static str {
        match self {
            StoreId::Coauthor => "coauthor-settings.json",
            StoreId::Skills => "skills-settings.json",
            StoreId::Research => "research-settings.json",
        }
    }
}

/// When a change is felt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    /// On the next redraw or the next use: the TUI watches `client.toml`
    /// (lote 135a) and the rest is read every time it is used.
    Now,
    /// The turn that is running already has its agent built.
    NextTurn,
    /// The next time a session is opened (the recap).
    NextSession,
    /// The server reads its own TOML once, at start-up.
    Restart,
}

impl Applies {
    /// The word the answer prints, and the one the `.ftl` says.
    pub fn as_str(self) -> &'static str {
        match self {
            Applies::Now => "now",
            Applies::NextTurn => "next turn",
            Applies::NextSession => "next session",
            Applies::Restart => "restart",
        }
    }
}

/// Whether the agent may write the key at all.
///
/// There is no `Free`: writing configuration always asks the person
/// (`always_requires_approval`, §2.5). `Never` does not ask, because it does
/// not happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// It is in `read_config` and writing it asks the person.
    Asks,
    /// It is not in `read_config` and writing it is refused with no question.
    Never,
}

/// One row: a key, or a shape of key with a hole in it.
///
/// A hole is written `{name}` and matches exactly one dot-free segment, so
/// `connection.model_context_sizes.<model>` is one row and not one row per
/// model on the machine.
#[derive(Debug, Clone, Copy)]
pub struct ConfigKey {
    pub key: &'static str,
    pub kind: Kind,
    pub home: Home,
    pub applies: Applies,
    pub gate: Gate,
    /// The FTL key of the warning the permission card shows, when there is one
    /// (`config-note-spends`). The sentence is in `locales/{es,en}` so the
    /// person reads it in their language.
    pub note: Option<&'static str>,
    /// One line, in English like every tool result, said in `read_config`.
    pub doc: &'static str,
}

/// The table. Every key the agent may touch, and every key it may not.
///
/// Order matters only for the order of the answer: keys are grouped by the file
/// they live in, and the `[ui]` ones come first because they are the ones
/// people ask for.
pub const KEYS: &[ConfigKey] = &[
    // ---- client.toml: the person's own screen ---------------------------------
    ConfigKey {
        key: "ui.theme",
        kind: Kind::Theme,
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "The colours of the interface: any theme name the catalogue in force offers.",
    },
    ConfigKey {
        key: "ui.lang",
        kind: Kind::OneOf(&["es", "en"]),
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "The language of the interface: `es` or `en`.",
    },
    ConfigKey {
        key: "ui.skills_enabled",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: Some("config-note-skills"),
        doc: "Whether the skills subsystem runs at all: off, the index is not in the prompt and the tool that loads a skill answers that the person has them off.",
    },
    ConfigKey {
        key: "ui.claude_code_skills_enabled",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: Some("config-note-skills"),
        doc: "Whether the Claude Code skills under `~/.claude` are imported as skills.",
    },
    ConfigKey {
        key: "ui.bar.spend",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether the top bar paints what this conversation has spent.",
    },
    ConfigKey {
        key: "ui.bar.branch",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether the status bar paints the git branch of the folder, with its distance to the upstream.",
    },
    ConfigKey {
        key: "notify.desktop",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: Some("config-note-notices"),
        doc: "Whether Blazer may put notices on the desktop when a turn ends or a question waits.",
    },
    // ---- `[person]`: who they are and how they want to be answered (lote 156) --
    //
    // The instructions live on the person's side of the machine, and the reason
    // is the same one that keeps the language out of a detector: only the person
    // knows how they want to be answered. The terminal reads `[person]` from its
    // `client.toml`; the server keeps the same shape in `personalization.json`
    // for the web and the coder. Both are `Personalization`, so the sentences a
    // person gets cannot drift between the browser and the terminal.
    ConfigKey {
        key: "person.instructions",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "Free text the person wrote for the agent — «Always answer in Spanish». It goes into \
              the prompt verbatim, in its own block, above the default style and below the rules \
              about safety and permissions.",
    },
    ConfigKey {
        key: "person.nickname",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "The name the person goes by. It is how the agent addresses them, not a login.",
    },
    ConfigKey {
        key: "person.occupation",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "What the person does, so an explanation can start from what they already know.",
    },
    ConfigKey {
        key: "person.about",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "Anything else the person wants the agent to know about them («más sobre ti»).",
    },
    ConfigKey {
        key: "person.tone.warmth",
        kind: Kind::OneOf(&["less", "default", "more"]),
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "How warm the answers should be: `less`, `default` or `more`. `default` writes no \
              sentence and is what an absent key means.",
    },
    ConfigKey {
        key: "person.tone.enthusiasm",
        kind: Kind::OneOf(&["less", "default", "more"]),
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "How enthusiastic the answers should sound: `less`, `default` or `more`.",
    },
    ConfigKey {
        key: "person.tone.emoji",
        kind: Kind::OneOf(&["less", "default", "more"]),
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "Whether the answers carry emoji: `less` means none, `more` means now and then.",
    },
    ConfigKey {
        key: "person.tone.structure",
        kind: Kind::OneOf(&["less", "default", "more"]),
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "Headings and lists: `less` prefers prose, `more` asks for short headings and lists \
              where they help. `default` leaves the workload's own guidance alone.",
    },

    // ---- the models of tasks, and the recap -----------------------------------
    ConfigKey {
        key: "recap.enabled",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::NextSession,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "Whether coming back to a session that was closed writes a «where you left off» card.",
    },
    ConfigKey {
        key: "recap.provider",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextSession,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "The provider that writes the recap card. Absent: the session's own.",
    },
    ConfigKey {
        key: "recap.model",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextSession,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "The model that writes the recap card. Absent: the session's own.",
    },
    ConfigKey {
        key: "connection.model_context_sizes.{model}",
        kind: Kind::U32,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "The context window, in tokens, of one model, when the catalogue is wrong about it.",
    },
    ConfigKey {
        key: "connection.model_output_tokens.{model}",
        kind: Kind::U32,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "The most tokens one answer may have, per model.",
    },
    ConfigKey {
        key: "workloads.{mode}.{task}.provider",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "The provider that runs one task: `{mode}` is `server` or `direct`, `{task}` is title, \
              web_filter, vision, recap, review, compaction, decision or default — and `voice`, the \
              reading voice, which is one model more and lands in its own lot.",
    },
    ConfigKey {
        key: "workloads.{mode}.{task}.model",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::NextTurn,
        gate: Gate::Asks,
        note: None,
        doc: "The model that runs one task, beside the provider of the row above.",
    },
    // ---- the profiles of sub-agents ------------------------------------------
    ConfigKey {
        key: "agents.{name}.provider",
        kind: Kind::Text,
        home: Home::AgentsToml,
        applies: Applies::Restart,
        gate: Gate::Asks,
        note: None,
        doc: "The provider one `[agents.<name>]` profile runs on. The server builds its agents at \
              start-up, so this one is felt on the next restart.",
    },
    ConfigKey {
        key: "agents.{name}.model",
        kind: Kind::Text,
        home: Home::AgentsToml,
        applies: Applies::Restart,
        gate: Gate::Asks,
        note: None,
        doc: "The model of one `[agents.<name>]` profile, beside its provider.",
    },
    // ---- the server's own files ----------------------------------------------
    ConfigKey {
        key: "providers.{id}.model_context_sizes.{model}",
        kind: Kind::U32,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "The context window of one model of one provider, on the server.",
    },
    ConfigKey {
        key: "providers.{id}.model_output_tokens.{model}",
        kind: Kind::U32,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "The most tokens one answer may have, per model and provider, on the server.",
    },
    ConfigKey {
        key: "providers.{id}.enabled",
        kind: Kind::Bool,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether one server provider may be used. `false` switches it off and keeps its key \
              and settings; absent is on, which is what every file says until somebody switches \
              it off.",
    },
    // ---- los ajustes de usuario avanzado de un modelo local (lotes 149, 151) ---
    //
    // Sin pantalla que los edite, por decisión del 06-12: se tocan a mano o por
    // aquí. Y se validan con el lector que los carga, no con una copia de
    // las reglas: un `body` de variante que nombra una clave gestionada se
    // rechaza igual que al arrancar (variants::validate).
    ConfigKey {
        key: "providers.{id}.model_sampling.{model}",
        kind: Kind::Json,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "One model's sampling on the server: temperature, top_p, top_k, min_p, the two \
              penalties and repeat_penalty, together (`thinking` and `plain` override them per \
              mode). Absent, the model samples with the endpoint's defaults.",
    },
    ConfigKey {
        key: "providers.{id}.model_variants.{variant}",
        kind: Kind::Json,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "One model variant of the server: a name of its own that points at a real model of \
              the same provider (\"model\"), an optional \"label\" and a \"body\" merged into that \
              model's requests. A body key Blazer writes itself is refused.",
    },
    ConfigKey {
        key: "agent.skills_enabled",
        kind: Kind::Bool,
        home: Home::Store(StoreId::Skills),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: Some("config-note-skills"),
        doc: "The server's own skills switch, in its runtime store.",
    },
    ConfigKey {
        key: "git.coauthor",
        kind: Kind::Bool,
        home: Home::Store(StoreId::Coauthor),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether the commits Blazer makes carry its co-author line.",
    },
    ConfigKey {
        key: "research.searcher_model",
        kind: Kind::Text,
        home: Home::Store(StoreId::Research),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "The model that runs the searches of a Deep Research run.",
    },
    ConfigKey {
        key: "research.curator_model",
        kind: Kind::Text,
        home: Home::Store(StoreId::Research),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "The model that curates what a Deep Research run found.",
    },
    ConfigKey {
        key: "research.reviewer_model",
        kind: Kind::Text,
        home: Home::Store(StoreId::Research),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: Some("config-note-spends"),
        doc: "The model that reviews a Deep Research run before it is written down.",
    },
    ConfigKey {
        key: "research.reviewer_enabled",
        kind: Kind::Bool,
        home: Home::Store(StoreId::Research),
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether a Deep Research run is reviewed at all.",
    },
    ConfigKey {
        key: "connectors.{id}.enabled",
        kind: Kind::Bool,
        home: Home::Connectors,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "Whether one connector's tools are offered at all.",
    },
    ConfigKey {
        key: "mcp.servers.{name}",
        kind: Kind::Json,
        home: Home::Mcp,
        applies: Applies::Now,
        gate: Gate::Asks,
        note: None,
        doc: "One MCP server of the server's own `mcp.json`: `{\"type\": \"stdio\", \"command\": \
              \"…\"}` or `{\"type\": \"http\", \"url\": \"https://…\"}`. The other servers are \
              kept, and the connection manager re-reads the file when it is written, so the \
              tools are there on the next call — no restart.",
    },

    // ---- Never: in the table so a refusal can say why ------------------------
    ConfigKey {
        key: "connection.api_key",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "A credential's value. Never: a value a model writes has already travelled.",
    },
    ConfigKey {
        key: "connection.access_client_id",
        kind: Kind::Text,
        home: Home::ClientToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "The server account's client id. Never: it is a credential, not a setting.",
    },
    ConfigKey {
        key: "providers.{id}.api_key",
        kind: Kind::Text,
        home: Home::ProvidersStore,
        applies: Applies::Now,
        gate: Gate::Never,
        note: None,
        doc: "A provider's key on the server. Never: the provider panel is where it is typed.",
    },
    ConfigKey {
        key: "auth.{provider}",
        kind: Kind::Text,
        home: Home::AuthStore,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "The stored credential of one provider. Never read and never written here.",
    },
    ConfigKey {
        key: "permissions.allow",
        kind: Kind::Rule,
        home: Home::Permissions,
        applies: Applies::Now,
        gate: Gate::Never,
        note: None,
        doc: "Rules that let a call pass with no question. Never: loosening security is the \
              person's decision, and `deny` beats `ask` beats `allow`.",
    },
    // The two that tighten are `Never` as well, and that is the owner's call of
    // 10-12 rather than a security argument: he wanted no permission rule
    // written by the agent in the first version, so the agent asks the person to
    // edit `permissions.json` by hand (lote 204, point 3).
    ConfigKey {
        key: "permissions.deny",
        kind: Kind::Rule,
        home: Home::Permissions,
        applies: Applies::Now,
        gate: Gate::Never,
        note: None,
        doc: "One rule of the user's `deny` list (a tool, or `bash(git push*)`). Never: the \
              first version has the agent ask for the permission rules, not write them, \
              and it is the person who edits `permissions.json`.",
    },
    ConfigKey {
        key: "permissions.ask",
        kind: Kind::Rule,
        home: Home::Permissions,
        applies: Applies::Now,
        gate: Gate::Never,
        note: None,
        doc: "One rule of the user's `ask` list, so the call asks in every mode. Never, for \
              the same reason as `deny`: the permission rules are edited by the person.",
    },
    ConfigKey {
        key: "agent.auto_approve_read_only",
        kind: Kind::Bool,
        home: Home::ServerToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "A security switch of the server. Never: it decides who is asked, so the agent \
              does not move it.",
    },
    ConfigKey {
        key: "backend.allow_outbound_api",
        kind: Kind::Bool,
        home: Home::ServerToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "Whether the server may reach the network. Never: a chat does not widen its own reach.",
    },
    ConfigKey {
        key: "agent.system_prompt",
        kind: Kind::Text,
        home: Home::ServerToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "The server's own system prompt. Never: a prompt changed from a chat is a surprise, \
              not a setting.",
    },
    ConfigKey {
        key: "server.host",
        kind: Kind::Text,
        home: Home::ServerToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "The address the server listens on. Never: nothing listens somewhere else because \
              a conversation asked.",
    },
    ConfigKey {
        key: "server.port",
        kind: Kind::U32,
        home: Home::ServerToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "The port the server listens on. Never, for the same reason as its address.",
    },
    ConfigKey {
        key: "peers.local",
        kind: Kind::OneOf(&["allow", "off"]),
        home: Home::ClientToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "Whether this client and the other Blazer windows of this computer see each other \
              and leave messages. Never, for the same reason as the other machines.",
    },
    ConfigKey {
        key: "peers.remote",
        kind: Kind::OneOf(&["ask", "allow", "off"]),
        home: Home::ClientToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "What this client does with a message from a session on another machine. Never: it \
              decides who may talk to you, and it is read once on purpose.",
    },
    ConfigKey {
        key: "remote.all",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::Now,
        gate: Gate::Never,
        note: None,
        doc: "Whether every session of this client may be driven from elsewhere. Never: \
              remote control is the person's decision.",
    },
    ConfigKey {
        key: "deck.enabled",
        kind: Kind::Bool,
        home: Home::ClientToml,
        applies: Applies::Restart,
        gate: Gate::Never,
        note: None,
        doc: "Whether the sessions of this client are announced to the Fenix Deck. Never: it says \
              where you are.",
    },
];

/// The row for one concrete key, with the holes it filled.
///
/// `None` is "not a key of the registry", which is not the same as "a key of
/// the registry with `Gate::Never`": the caller asks [`is_never`] to tell the
/// two refusals apart.
pub fn lookup(key: &str) -> Option<(&'static ConfigKey, Vec<String>)> {
    let segments: Vec<&str> = key.split('.').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }
    KEYS.iter().find_map(|row| {
        let holes = matches_shape(row.key, &segments)?;
        Some((row, holes))
    })
}

/// The holes a pattern fills for one key, or `None` when the key is another
/// shape. A hole is one dot-free, non-empty segment.
fn matches_shape(pattern: &str, segments: &[&str]) -> Option<Vec<String>> {
    let wanted: Vec<&str> = pattern.split('.').collect();
    if wanted.len() != segments.len() {
        return None;
    }
    let mut holes = Vec::new();
    for (want, got) in wanted.iter().zip(segments) {
        match want.strip_prefix('{').and_then(|rest| rest.strip_suffix('}')) {
            Some(name) if !name.is_empty() => {
                if got.is_empty() {
                    return None;
                }
                holes.push((*got).to_string());
            }
            Some(_) => return None,
            None if want == got => {}
            None => return None,
        }
    }
    Some(holes)
}

/// The rows `read_config` prints: everything except the `Never` ones.
pub fn listed() -> impl Iterator<Item = &'static ConfigKey> {
    KEYS.iter().filter(|row| row.gate == Gate::Asks)
}

/// Whether a value looks like a credential and may not be shown.
pub fn looks_like_credential(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() {
        return false;
    }
    // What the providers in use mint their keys with. The prefixes are the
    // reliable half: a token's body is random, so nothing can be said about it
    // by looking.
    const LOWER_PREFIXES: &[&str] = &[
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "hf_",
        "glpat-",
        "npm_",
        "xai-",
        "pplx-",
        "fal-",
    ];
    const MIXED_PREFIXES: &[&str] = &["AKIA", "ASIA", "AIza"];
    let lowered = value.to_ascii_lowercase();
    if LOWER_PREFIXES.iter().any(|prefix| lowered.starts_with(prefix))
        || MIXED_PREFIXES.iter().any(|prefix| value.starts_with(prefix))
    {
        return true;
    }
    // Beyond the prefixes, the shape of a minted token: one long run with no
    // space in it, mixed case and a figure. A model name (`claude-sonnet-4-5`)
    // is lowercase; a path and a URL carry dots and slashes and are short.
    !value.contains(char::is_whitespace)
        && value.chars().count() >= 32
        && value.chars().any(|c| c.is_ascii_uppercase())
        && value.chars().any(|c| c.is_ascii_lowercase())
        && value.chars().any(|c| c.is_ascii_digit())
}

/// What a redacted value reads as, in one word the model and the person share.
pub const REDACTED: &str = "<redacted>";

/// A value safe to put in an answer: the same value, with every string that
/// looks like a credential replaced by [`REDACTED`].
pub fn redact(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) if looks_like_credential(&text) => {
            serde_json::Value::String(REDACTED.to_string())
        }
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(redact).collect())
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, redact(value)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row can be read back: a key the matcher cannot find is a key that
    /// `read_config` prints and `set_config` then refuses, which is the one
    /// inconsistency this table exists to prevent.
    #[test]
    fn every_key_in_the_table_resolves_to_its_own_row() {
        for row in KEYS {
            let concrete = concrete(row.key);
            let (found, holes) = lookup(&concrete).unwrap_or_else(|| {
                panic!(
                    "{} is in the table and lookup() does not find it \
                     (`{concrete}` is what a file would hold)",
                    row.key
                )
            });
            assert_eq!(
                found.key, row.key,
                "{concrete} landed on {}, not on its own row",
                found.key
            );
            assert_eq!(
                holes.len(),
                row.key.matches('{').count(),
                "{} filled {} hole(s), the row has {}",
                row.key,
                holes.len(),
                row.key.matches('{').count()
            );
        }
    }

    /// The list is closed. Every one of these is a key somebody would try, and
    /// none of them is a row: a table that says yes to these is not closed.
    #[test]
    fn a_key_outside_the_table_is_refused() {
        for key in [
            "ui",
            "ui.themes",
            "ui.theme.dark",
            "connection",
            "connection.model",
            // The conversation's own pair is never a setting the agent writes:
            // `/model` and `/provider` are the person's, and §6.2 of the design
            // answered «only the numbers».
            "connection.provider",
            "connection.base_url",
            "connection.mode",
            "connection.model_context_sizes",
            "workloads",
            "workloads.direct.title",
            "recap",
            "mode",
            "permissions",
            "permissions.deny.all",
            "server.tls",
            "ui.bar",
        ] {
            assert!(
                lookup(key).is_none(),
                "{key} is not in the registry and lookup() accepts it"
            );
        }
    }

    /// The point of the two gates: a `Never` row exists in the table and does
    /// not exist in the list the tool prints.
    #[test]
    fn a_never_key_is_in_the_table_and_not_in_the_list() {
        let never: Vec<&str> = KEYS
            .iter()
            .filter(|row| row.gate == Gate::Never)
            .map(|row| row.key)
            .collect();
        assert!(
            !never.is_empty(),
            "the table has no Never row: credentials, permissions that loosen and \
             the server's address are all keys somebody will ask for, and a row is \
             what lets the refusal say why"
        );
        let listed: Vec<&str> = listed().map(|row| row.key).collect();
        for key in &never {
            assert!(
                !listed.contains(key),
                "{key} is Never and read_config prints it"
            );
        }
        for row in KEYS {
            if row.gate == Gate::Asks {
                assert!(
                    listed.contains(&row.key),
                    "{} is writable and read_config hides it",
                    row.key
                );
            }
        }
    }

    /// Lote 204, punto 3: the owner's decision of 10-12 — the configuring agent
    /// does not write the permission rules in the first version, neither the
    /// ones that loosen nor the ones that tighten. `deny` and `ask` used to be
    /// `Asks`; both stay in the table as `Never` rows so the refusal can say
    /// why, and the person keeps editing `permissions.json` by hand.
    #[test]
    fn the_permission_rules_are_the_persons_and_not_the_agents() {
        for key in ["permissions.deny", "permissions.ask", "permissions.allow"] {
            let (row, _holes) =
                lookup(key).unwrap_or_else(|| panic!("{key} is a setting with no row"));
            assert_eq!(row.home, Home::Permissions, "{key} lives in another file");
            assert_eq!(
                row.gate,
                Gate::Never,
                "{key} is writable by the agent, and the decision is that it is not"
            );
            assert!(
                row.doc.to_lowercase().contains("never"),
                "{key} is Never and its line does not say why: {}",
                row.doc
            );
        }
        let listed: Vec<&str> = listed().map(|row| row.key).collect();
        for key in ["permissions.deny", "permissions.ask"] {
            assert!(
                !listed.contains(&key),
                "{key} is refused and read_config still prints it"
            );
        }
    }

    /// Two rows with the same shape would make `lookup` answer one of them at
    /// random, and the writer would save to the other one's file.
    #[test]
    fn no_two_rows_claim_the_same_shape() {
        let shape = |key: &str| {
            key.split('.')
                .map(|segment| {
                    if segment.starts_with('{') {
                        "{}"
                    } else {
                        segment
                    }
                })
                .collect::<Vec<_>>()
                .join(".")
        };
        for (index, row) in KEYS.iter().enumerate() {
            for other in &KEYS[index + 1..] {
                assert_ne!(
                    shape(row.key),
                    shape(other.key),
                    "{} and {} have the same shape",
                    row.key,
                    other.key
                );
            }
        }
    }

    /// The net under the rule: none of the `Asks` rows is a credential, and a
    /// value that is one never leaves in an answer anyway.
    #[test]
    fn a_value_that_looks_like_a_credential_is_redacted() {
        for secret in [
            "sk-proj-abc123",
            "ghp_0123456789abcdef",
            "github_pat_11ABCDEFG",
            "xoxb-1234-5678",
            "AKIAIOSFODNN7EXAMPLE",
            "hf_abcdefghijklmnop",
            "AIzaSyD-1234567890",
            "Zm9vYmFyVGhpc0lzQVNlY3JldEtleTEyMzQ1Njc4",
        ] {
            assert!(
                looks_like_credential(secret),
                "{secret} would travel to the provider as a value"
            );
        }
        for innocent in [
            "latte",
            "es",
            "qwen3-coder",
            "claude-sonnet-4-5-20250929",
            "http://localhost:11434/v1",
            "https://api.mistral.ai",
            "deepseek",
            "",
            "an essay about lighthouses, with spaces in it",
        ] {
            assert!(
                !looks_like_credential(innocent),
                "{innocent} is not a credential and redacting it makes the answer lie"
            );
        }

        let answer = redact(serde_json::json!({
            "recap.provider": "sk-live-0123456789abcdef",
            "recap.model": "qwen3-coder",
            "connection.model_context_sizes": { "qwen4": 32768 },
        }));
        let text = answer.to_string();
        assert!(
            !text.contains("sk-live"),
            "the value of a key is not a place a credential hides: {text}"
        );
        assert_eq!(answer["recap.model"], "qwen3-coder");
        assert_eq!(answer["connection.model_context_sizes"]["qwen4"], 32768);
    }

    /// Every row says which file to edit by hand, because that is the sentence
    /// a refusal has to be able to finish.
    #[test]
    fn every_row_names_a_file_and_a_reason() {
        for row in KEYS {
            assert!(
                !row.home.file().is_empty(),
                "{} lives nowhere",
                row.key
            );
            assert!(
                row.doc.len() > 10,
                "{} has no line saying what it is for",
                row.key
            );
            if row.gate == Gate::Never {
                let line = row.doc.to_lowercase();
                assert!(
                    line.contains("never") || line.contains("not "),
                    "{} is Never and its line does not say why: {}",
                    row.key,
                    row.doc
                );
            }
            if let Some(note) = row.note {
                assert!(
                    note.starts_with("config-note-"),
                    "{} carries `{note}`, which is not an FTL key of the notes table",
                    row.key
                );
            }
        }
    }

    /// A hole is one segment, never half a key: the matcher must not read
    /// `workloads.direct.title.provider.deep` as the row.
    #[test]
    fn a_hole_matches_exactly_one_segment() {
        assert!(lookup("connection.model_context_sizes.a.b").is_none());
        assert!(lookup("workloads.direct.title").is_none());
        assert_eq!(
            lookup("workloads.server.review.model")
                .expect("a task's model is a key")
                .1,
            vec!["server".to_string(), "review".to_string()]
        );
    }

    /// Lote 156: the tone's words are the registry's and the type's at once. A
    /// menu that offers `more` and a validator that refuses it is a setting
    /// nobody can save, and a row whose key spells an axis the reader does not
    /// know is a sentence that never reaches the prompt.
    #[test]
    fn the_tone_rows_agree_with_the_personalization_itself() {
        use crate::personalization::{Axis, ToneAxis};

        for axis in ToneAxis::ALL {
            let key = format!("person.tone.{}", axis.key());
            let (row, holes) = lookup(&key)
                .unwrap_or_else(|| panic!("{key} is the axis's name and has no row"));
            assert!(holes.is_empty());
            assert_eq!(row.home, Home::ClientToml);
            assert_eq!(row.applies, Applies::NextTurn);
            let Kind::OneOf(words) = row.kind else {
                panic!("{key} takes a word of a fixed list, not {:?}", row.kind);
            };
            for direction in [Axis::Less, Axis::Default, Axis::More] {
                assert!(
                    words.contains(&direction.as_str()),
                    "{key} refuses `{}`: the panel offers it",
                    direction.as_str()
                );
            }
            assert_eq!(words.len(), 3, "{key} offers more than the three words");
        }

        // And the fields a person writes with words instead of axes.
        for key in ["person.instructions", "person.nickname", "person.occupation", "person.about"] {
            let (row, _) = lookup(key).unwrap_or_else(|| panic!("{key} has no row"));
            assert_eq!(row.kind, Kind::Text, "{key} is text");
            assert_eq!(row.home, Home::ClientToml, "{key} is the person's file");
        }
    }

    /// A file written by hand is what the answer points at; an empty hole is
    /// not a key (`workloads..title.provider` is a typo, not a row).
    #[test]
    fn an_empty_hole_is_not_a_key() {
        for key in [
            "connection.model_context_sizes.",
            "workloads..title.provider",
            "agents..provider",
        ] {
            assert!(lookup(key).is_none(), "{key} has an empty segment");
        }
    }

    /// A row whose key names a hole but whose doc forgets it, and the sample
    /// every test builds from it.
    fn concrete(key: &str) -> String {
        let mut index = 0;
        key.split('.')
            .map(|segment| {
                if segment.starts_with('{') {
                    index += 1;
                    ["qwen4", "direct", "title", "investigador", "coauthor"][index - 1].to_string()
                } else {
                    segment.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(".")
    }
}
