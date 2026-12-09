use crate::tui::messages::{display_width, truncate_display_text};

/// ASCII logo rendered during the startup splash
pub const BLAZER_LOGO: &[&str] = &[
    " ██████╗ ██╗      █████╗ ███████╗███████╗██████╗ ",
    " ██╔══██╗██║     ██╔══██╗╚══███╔╝██╔════╝██╔══██╗",
    " ██████╔╝██║     ███████║  ███╔╝ █████╗  ██████╔╝",
    " ██╔══██╗██║     ██╔══██║ ███╔╝  ██╔══╝  ██╔══██╗",
    " ██████╔╝███████╗██║  ██║███████╗███████╗██║  ██║",
    " ╚═════╝ ╚══════╝╚═╝  ╚═╝╚══════╝╚══════╝╚═╝  ╚═╝",
];

/// Frame count at which the splash animation is considered fully done.
/// SWEEP_END=38 + 12 buffer. At ~50 ms/frame → ~2500 ms total.
pub const SPLASH_DONE_FRAME: u64 = 50;

/// Characters used for the matrix rain effect
pub const RAIN_CHARS: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'A', 'B', 'C',
    'D', 'E', 'F', '|', '/', '\\', '-', '+', '*', '#', '@', '!', '?', '%', '$', '░', '▒', '▓', '│',
    '═', '╠', '╣',
];

/// What a command does when the agent is already working on the turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandWhenBusy {
    /// Runs at once: it only touches the screen, a picker or local settings.
    Immediate,
    /// Waits for the turn to end.
    WaitTurn,
    /// Waits, but drains out of the queue while the turn is still running.
    WaitWithoutBlocking,
}

/// Which dispatcher owns a command's handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandDispatcher {
    /// `commands.rs::handle_command`
    Sync,
    /// `app_session_state.rs::handle_command_async`
    Async,
}

/// The real handler behind a row of `COMMANDS`.
///
/// The dispatchers match on these variants, not on the typed text, and their
/// matches are exhaustive: adding a variant without an arm does not compile.
/// That is what makes «every listed command has a handler» a fact rather than
/// a string search over source files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandHandler {
    Sync(SyncCommand),
    Async(AsyncCommand),
}

impl CommandHandler {
    pub fn dispatcher(self) -> CommandDispatcher {
        match self {
            Self::Sync(_) => CommandDispatcher::Sync,
            Self::Async(_) => CommandDispatcher::Async,
        }
    }

}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncCommand {
    Clear,
    New,
    FamilyHelp,
    Tools,
    Coauthor,
    Mode,
    Model,
    Effort,
    Search,
    Provider,
    Apiformat,
    Server,
    Usage,
    Status,
    Recap,
    Review,
    Key,
    Probe,
    Todo,
    Skill,
    Permissions,
    Extras,
    Cost,
    Thinking,
    Attach,
    Sessions,
    Rewind,
    Fork,
    Btw,
    Models,
    Generation,
    Agents,
    Ask,
    Goal,
    ComputerUse,
    Browser,
    /// Code mode: the session's `run_script` door (`/tools script`).
    Script,
    Sk,
    Exa,
    Help,
    Theme,
    Matrix,
    Lang,
    Remote,
    Take,
    Peers,
    Deck,
    Dictation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncCommand {
    Compact,
    Mcp,
    Context,
    MaxOutput,
    ToolMode,
    Login,
    Sync,
    Link,
    Workspace,
}

/// One row per command — not per spelling. `short` is the primary alias shown
/// in the menu; `aliases` are the other names that resolve to it.
pub struct CommandSpec {
    pub name: &'static str,
    pub short: &'static str,
    pub aliases: &'static [&'static str],
    /// Fluent key resolved at render time via `tr!`.
    pub desc: &'static str,
    pub when_busy: CommandWhenBusy,
    pub needs_server: bool,
    /// The command changes something the running turn cannot see; its effect
    /// starts with the next turn (the agent is rebuilt per turn).
    pub next_turn: bool,
    pub handler: CommandHandler,
}

impl CommandSpec {
    /// Every spelling that reaches this row: the name, the menu alias and any
    /// extra aliases, without repeating the same spelling.
    pub fn tokens(&self) -> impl Iterator<Item = &'static str> + '_ {
        let name = self.name;
        let short = self.short;
        std::iter::once(name)
            .chain(std::iter::once(short).filter(move |token| *token != name))
            .chain(
                self.aliases
                    .iter()
                    .copied()
                    .filter(move |token| *token != name && *token != short),
            )
    }
}

/// Available slash commands: one row per command, with its alias(es), its
/// description key, what it does while the agent is working, whether it needs
/// a server, and its real handler.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "clear",
        short: "c",
        aliases: &[],
        desc: "cmddesc-clear",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Clear),
    },
    CommandSpec {
        name: "new",
        short: "n",
        aliases: &[],
        desc: "cmddesc-new",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::New),
    },
    CommandSpec {
        // `/resume` is what Claude Code, Codex and Vibe call opening a saved
        // conversation, and what Mistral Vibe lists next to `/sessions`; the
        // picker here is the same order (03-12).
        name: "sessions",
        short: "ls",
        aliases: &["resume"],
        desc: "cmddesc-sessions",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Sessions),
    },
    CommandSpec {
        name: "compact",
        short: "cmp",
        aliases: &[],
        desc: "cmddesc-compact",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Compact),
    },
    CommandSpec {
        name: "mcp",
        short: "mcp",
        aliases: &[],
        desc: "cmddesc-mcp",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Mcp),
    },
    CommandSpec {
        name: "mode",
        short: "m",
        aliases: &[],
        desc: "cmddesc-mode",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Mode),
    },
    CommandSpec {
        name: "model",
        short: "lm",
        aliases: &[],
        desc: "cmddesc-model",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: true,
        handler: CommandHandler::Sync(SyncCommand::Model),
    },
    CommandSpec {
        name: "models",
        short: "mods",
        aliases: &[],
        desc: "cmddesc-models",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Models),
    },
    CommandSpec {
        name: "generation",
        short: "gen",
        aliases: &[],
        desc: "cmddesc-generation",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Generation),
    },
    CommandSpec {
        name: "effort",
        short: "e",
        aliases: &[],
        desc: "cmddesc-effort",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: true,
        handler: CommandHandler::Sync(SyncCommand::Effort),
    },
    CommandSpec {
        name: "provider",
        short: "p",
        aliases: &[],
        desc: "cmddesc-provider",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: true,
        handler: CommandHandler::Sync(SyncCommand::Provider),
    },
    CommandSpec {
        name: "search",
        short: "s",
        aliases: &[],
        desc: "cmddesc-search",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: true,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Search),
    },
    CommandSpec {
        name: "apiformat",
        short: "af",
        aliases: &[],
        desc: "cmddesc-apiformat",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Apiformat),
    },
    CommandSpec {
        name: "server",
        short: "srv",
        aliases: &[],
        desc: "cmddesc-server",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: true,
        handler: CommandHandler::Sync(SyncCommand::Server),
    },
    CommandSpec {
        name: "login",
        short: "login",
        aliases: &[],
        desc: "cmddesc-login",
        when_busy: CommandWhenBusy::WaitWithoutBlocking,
        needs_server: true,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Login),
    },
    CommandSpec {
        name: "link",
        short: "link",
        aliases: &[],
        desc: "cmddesc-link",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: true,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Link),
    },
    CommandSpec {
        name: "sync",
        short: "sync",
        aliases: &[],
        desc: "cmddesc-sync",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: true,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Sync),
    },
    CommandSpec {
        name: "workspace",
        short: "ws",
        aliases: &[],
        desc: "cmddesc-workspace",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: true,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Workspace),
    },
    CommandSpec {
        name: "tools",
        short: "tools",
        aliases: &[],
        desc: "cmddesc-tools",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Tools),
    },
    CommandSpec {
        name: "coauthor",
        short: "coauthor",
        aliases: &[],
        desc: "cmddesc-coauthor",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Coauthor),
    },
    CommandSpec {
        name: "thinking",
        short: "t",
        aliases: &[],
        desc: "cmddesc-thinking",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Thinking),
    },
    CommandSpec {
        name: "attach",
        short: "att",
        aliases: &[],
        desc: "cmddesc-attach",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Attach),
    },
    CommandSpec {
        // `/revert` and `/rv` are what it used to be called; they stay as
        // aliases, so the old name keeps doing the same thing.
        name: "rewind",
        short: "rv",
        aliases: &["revert"],
        desc: "cmddesc-rewind",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Rewind),
    },
    CommandSpec {
        name: "fork",
        short: "fork",
        aliases: &[],
        desc: "cmddesc-fork",
        when_busy: CommandWhenBusy::WaitTurn,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Fork),
    },
    // Codex's `/side`, under the name it also answers to: a fork that is not
    // kept. `Immediate` and not `WaitTurn` — asking the margin something while
    // the main is working is the case this exists for.
    CommandSpec {
        name: "btw",
        short: "btw",
        aliases: &[],
        desc: "cmddesc-btw",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Btw),
    },
    CommandSpec {
        name: "ask",
        short: "a",
        aliases: &[],
        desc: "cmddesc-ask",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Ask),
    },
    CommandSpec {
        name: "goal",
        short: "g",
        aliases: &[],
        desc: "cmddesc-goal",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Goal),
    },
    CommandSpec {
        name: "extras",
        short: "ext",
        aliases: &["conectores", "connectors"],
        desc: "cmddesc-extras",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Extras),
    },
    CommandSpec {
        name: "permisos",
        short: "perm",
        aliases: &["permissions"],
        desc: "cmddesc-permissions",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Permissions),
    },
    CommandSpec {
        name: "agents",
        short: "ag",
        aliases: &[],
        desc: "cmddesc-agents",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Agents),
    },
    CommandSpec {
        name: "computer-use",
        short: "cu",
        aliases: &[],
        desc: "cmddesc-computer-use",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::ComputerUse),
    },
    CommandSpec {
        name: "browser",
        short: "br",
        aliases: &[],
        desc: "cmddesc-browser",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Browser),
    },
    // Code mode (`run_script`, 08-12). Off by default and the session's, like
    // the two above: a model that writes a script well is not every model, and
    // this is the switch that says which one gets the door.
    CommandSpec {
        name: "script",
        short: "scr",
        aliases: &[],
        desc: "cmddesc-script",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Script),
    },
    CommandSpec {
        name: "exa",
        short: "exa",
        aliases: &[],
        desc: "cmddesc-exa",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Exa),
    },
    CommandSpec {
        name: "context",
        short: "ctx",
        aliases: &[],
        desc: "cmddesc-context",
        when_busy: CommandWhenBusy::WaitWithoutBlocking,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::Context),
    },
    CommandSpec {
        name: "usage",
        short: "uso",
        aliases: &[],
        desc: "cmddesc-usage",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Usage),
    },
    CommandSpec {
        name: "status",
        short: "st",
        aliases: &[],
        desc: "cmddesc-status",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Status),
    },
    CommandSpec {
        name: "recap",
        short: "rc",
        aliases: &[],
        desc: "cmddesc-recap",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Recap),
    },
    CommandSpec {
        // Reviewing what is uncommitted is what Codex and opencode spell
        // `/review`, and the name they use is the name it takes here. It is a
        // loose order — it fits as a subcommand of nothing — and a side call,
        // so a turn in flight is no reason to make the person wait (03-12,
        // block A). The maintainer asked for this one and explicitly NOT for `/init`.
        name: "review",
        short: "review",
        aliases: &[],
        desc: "cmddesc-review",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Review),
    },
    CommandSpec {
        name: "cost",
        short: "spend",
        aliases: &[],
        desc: "cmddesc-cost",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Cost),
    },
    CommandSpec {
        name: "todo",
        short: "todos",
        aliases: &[],
        desc: "cmddesc-todo",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Todo),
    },
    CommandSpec {
        name: "skill",
        short: "skill",
        aliases: &[],
        desc: "cmddesc-skill",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Skill),
    },
    CommandSpec {
        name: "skills",
        short: "skills",
        aliases: &[],
        desc: "cmddesc-skills-family",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::FamilyHelp),
    },
    CommandSpec {
        name: "probe",
        short: "pb",
        aliases: &[],
        desc: "cmddesc-probe",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Probe),
    },
    CommandSpec {
        name: "key",
        short: "k",
        aliases: &[],
        desc: "cmddesc-key",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Key),
    },
    CommandSpec {
        name: "maxoutput",
        short: "mo",
        aliases: &[],
        desc: "cmddesc-maxoutput",
        when_busy: CommandWhenBusy::WaitWithoutBlocking,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Async(AsyncCommand::MaxOutput),
    },
    CommandSpec {
        name: "toolmode",
        short: "tm",
        aliases: &[],
        desc: "cmddesc-toolmode",
        when_busy: CommandWhenBusy::WaitWithoutBlocking,
        needs_server: false,
        next_turn: true,
        handler: CommandHandler::Async(AsyncCommand::ToolMode),
    },
    CommandSpec {
        // `/skill` and `/skills` already own the proposals row above; this row
        // is the `/sk` master switch alone.
        name: "sk",
        short: "sk",
        aliases: &[],
        desc: "cmddesc-skills",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Sk),
    },
    CommandSpec {
        name: "dictation",
        short: "dic",
        aliases: &["dictado"],
        desc: "cmddesc-dictation",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Dictation),
    },
    CommandSpec {
        name: "theme",
        short: "th",
        aliases: &[],
        desc: "cmddesc-theme",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Theme),
    },
    CommandSpec {
        name: "deck",
        short: "dk",
        aliases: &[],
        desc: "cmddesc-deck",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Deck),
    },
    CommandSpec {
        name: "lang",
        short: "language",
        aliases: &[],
        desc: "cmddesc-lang",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Lang),
    },
    CommandSpec {
        name: "matrix",
        short: "mx",
        aliases: &[],
        desc: "cmddesc-matrix",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Matrix),
    },
    CommandSpec {
        name: "help",
        short: "h",
        aliases: &["?"],
        desc: "cmddesc-help",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Help),
    },
    CommandSpec {
        // Remote control of the sessions this process runs. `/remote` alone
        // says what is on; `live` offers this session, `all` offers every one
        // and is remembered in `client.toml`, `keep` (a copy on the server) is
        // still to come.
        name: "remote",
        short: "rem",
        aliases: &[],
        desc: "cmddesc-remote",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Remote),
    },
    CommandSpec {
        // Taking a session over — between two windows of this machine or
        // between two computers — belongs to the session, not to remote
        // control (decided 02-12): it is `/conv take`, and `/take` is its
        // shortcut the way `/fork` is `/conv fork`'s. `/remote` does not
        // reach it: the alias was retired on 03-12.
        name: "take",
        short: "take",
        aliases: &[],
        desc: "cmddesc-take",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Take),
    },
    CommandSpec {
        // The messages from other machines that `[peers] remote = "ask"` is
        // holding: `/peers` opens the oldest one and its two answers are the
        // rows. Loose, like `/take`, and never sent to the model.
        name: "peers",
        short: "peers",
        aliases: &[],
        desc: "cmddesc-peers",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Peers),
    },
];

/// Parse the arguments of `/ask <profile> <question...>`.
///
/// Returns `Ok((profile, question))` on success, or `Err(usage_message)` when
/// the input is missing the profile or the question.
///
/// The `raw` parameter is the full command string as received by the dispatcher
/// (e.g. `"/ask oracle_deepseek What is FOO?"`). Leading/trailing whitespace and
/// the `/ask` (or `/a`) prefix are stripped automatically.
pub fn parse_ask_command(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();

    // Strip the command token (`/ask` or `/a`) followed by whitespace or EOS.
    let rest = if let Some(r) = strip_command_token(trimmed, "/ask") {
        r
    } else if let Some(r) = strip_command_token(trimmed, "/a") {
        r
    } else {
        trimmed
    };

    if rest.is_empty() {
        return Err("usage: /ask <profile> <question>".to_string());
    }

    let mut parts = rest.splitn(2, char::is_whitespace);
    let profile = parts.next().unwrap_or("").trim();
    let question = parts.next().unwrap_or("").trim();

    if profile.is_empty() || question.is_empty() {
        return Err("usage: /ask <profile> <question>".to_string());
    }

    Ok((profile.to_string(), question.to_string()))
}

fn strip_command_token<'a>(input: &'a str, token: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(token)?;
    if rest.is_empty() {
        Some(rest)
    } else if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// Build the natural-language message sent to the main agent when the user
/// invokes `/ask`. The agent is expected to forward this to the `sub_agent`
/// tool with the given `profile`.
pub fn build_ask_message(profile: &str, question: &str) -> String {
    format!(
        "[oracle request — invoke this via the sub_agent tool]\n\
         profile: {}\n\
         task: {}\n\n\
         After the oracle responds, summarize its answer for me concisely.",
        profile, question
    )
}

/// Parses `/goal <objetivo>` / `/g <objetivo>`. Unlike `/ask`, there's only
/// one free-text argument — no leading profile token to split off.
pub fn parse_goal_command(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let rest = if let Some(r) = strip_command_token(trimmed, "/goal") {
        r
    } else if let Some(r) = strip_command_token(trimmed, "/g") {
        r
    } else {
        trimmed
    };
    let objective = rest.trim();
    if objective.is_empty() {
        return Err("usage: /goal <objetivo>".to_string());
    }
    Ok(objective.to_string())
}

/// The instruction injected as a normal user-role message when `/goal` is
/// run — NOT a system-prompt append, since the TUI rebuilds its Agent from
/// scratch on every submitted message.
pub fn build_goal_activation_message(objective: &str) -> String {
    format!(
        "[Goal Mode activation — objective: {}]\n\
        Inspect the project as needed, then propose in your next reply:\n\
        1. hard_conditions — real shell commands whose exit code 0 proves the objective is met\n\
        2. soft_criteria — free-text judgment criteria a command can't check\n\
        Wait for the user to confirm or request changes in a normal chat reply — no special syntax expected from them.\n\
        Once you judge the user has confirmed, call the activate_goal tool with the final objective, hard_conditions, and soft_criteria to actually start.",
        objective
    )
}

pub const READ_ONLY_TOOL_PREVIEW_LINES: usize = 32;
pub const GENERIC_TOOL_PREVIEW_LINES: usize = 8;

/// Resolve a typed first token (`/model`, `/Model`, `/lm`) to the canonical
/// command name. Case-insensitive, and an alias resolves to its command.
pub fn resolve_command_token(token: &str) -> Option<&'static str> {
    resolve_command_spec(token).map(|spec| spec.name)
}

/// The full row behind a typed token: name or any alias, in any case.
pub fn resolve_command_spec(token: &str) -> Option<&'static CommandSpec> {
    let token = token.trim();
    if !token.starts_with('/') {
        return None;
    }

    let command = token[1..].to_ascii_lowercase();
    if command.is_empty() {
        return None;
    }

    COMMANDS
        .iter()
        .find(|spec| spec.tokens().any(|name| name == command))
}

/// Damerau–Levenshtein distance (optimal string alignment), counting an
/// adjacent transposition as one edit: `/mdoe` is one letter away from
/// `/mode`, not two.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// A typo close enough to a real command to answer without spending a turn.
///
/// Only the first token counts, only a command-looking word (no `/`, no `.`)
/// is considered, and the budget is one edit for short names and two for
/// longer ones — so `/etc` or `/home/user` are left to the model as text. A
/// tie between two equally close commands is not guessed.
pub fn suggest_command(token: &str) -> Option<&'static str> {
    let token = token.trim();
    if resolve_command_spec(token).is_some() {
        return None;
    }
    let word = token.strip_prefix('/')?;
    if word.is_empty() || word.contains('/') || word.contains('.') {
        return None;
    }
    let word = word.to_ascii_lowercase();
    let max_distance = if word.chars().count() <= 4 { 1 } else { 2 };

    let mut best: Option<(usize, &'static str)> = None;
    let mut tied = false;
    for spec in COMMANDS {
        for name in spec.tokens() {
            if word.chars().count().abs_diff(name.chars().count()) > max_distance {
                continue;
            }
            let distance = edit_distance(&word, name);
            if distance == 0 || distance > max_distance {
                continue;
            }
            match best {
                None => best = Some((distance, spec.name)),
                Some((best_distance, best_name)) => {
                    if distance < best_distance {
                        best = Some((distance, spec.name));
                        tied = false;
                    } else if distance == best_distance && best_name != spec.name {
                        tied = true;
                    }
                }
            }
        }
    }
    if tied {
        None
    } else {
        best.map(|(_, name)| name)
    }
}

/// The TUI's own answer to a near-miss command, or `None` when the text should
/// go on to the model. Kept pure so the behaviour (and the path exception) can
/// be tested without a running App.
pub fn unknown_command_reply(
    lang: &unic_langid::LanguageIdentifier,
    token: &str,
) -> Option<String> {
    let suggestion = format!("/{}", suggest_command(token)?);
    Some(
        crate::tui::i18n::t(
            lang,
            "cmd-unknown-did-you-mean",
            &[("command", &token), ("suggestion", &suggestion)],
        )
        .to_string(),
    )
}

/// True when the first token looks like a command someone typed (known or
/// not): a slash followed by letters, digits or `-`, with no path separator.
/// Used so a slash line never becomes a session title, while `/etc/hosts`
/// keeps behaving like the path it is.
pub fn looks_like_slash_command(text: &str) -> bool {
    let Some(token) = text.split_whitespace().next() else {
        return false;
    };
    let Some(word) = token.strip_prefix('/') else {
        return false;
    };
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '?')
}

/// True when a slash line carries a credential as an argument. Those lines are
/// executed but never kept in the composer history (and, in a sub-agent panel
/// where commands are not executed, never sent as a message).
pub fn command_carries_secret(input: &str) -> bool {
    // A family spelling can carry the key: `/provider key sk-…` is `/key sk-…`.
    let line = match crate::tui::command_families::normalize_command_line(input) {
        crate::tui::command_families::CommandLine::Row(line)
        | crate::tui::command_families::CommandLine::Passthrough(line) => line,
        crate::tui::command_families::CommandLine::UnknownSubcommand { .. } => input.to_string(),
    };
    let parts: Vec<&str> = line.split_whitespace().collect();
    let Some(spec) = parts.first().and_then(|token| resolve_command_spec(token)) else {
        return false;
    };
    let is_clear = |value: &str| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "clear" | "none" | "remove"
        )
    };
    match spec.name {
        // `/exa` with no argument reports status; `/exa clear` removes the key.
        "exa" => parts
            .get(1)
            .is_some_and(|value| !is_clear(value) && *value != "status"),
        // `/provider api-key <token>` and `/provider remote <id> <token>`.
        // `api-key-env` names an environment variable, not the secret.
        "provider" => match parts.get(1).copied() {
            Some("api-key") => parts.get(2).is_some_and(|value| !is_clear(value)),
            Some("remote") => parts.len() >= 4,
            _ => false,
        },
        // `/login <usuario> <contraseña>` is a session, not a key, but the
        // password is just as secret in the history.
        "login" => parts.len() >= 3,
        _ => false,
    }
}

/// The project's own words in the base prompt, the way the web's chats carry
/// them (`## Project instructions`, `compose_agent_system_prompt`).
///
/// A folder linked to a project is a chat of that project, and the person
/// writes the text once, in the Proyecto tab. Without this the same paragraph
/// existed in the browser and not in the terminal — the «responde siempre en
/// español» case of 07-12, which sent the language back to a check in the loop.
///
/// Empty instructions add nothing: no heading, and no tokens spent saying that
/// there is nothing to say (DA5).
pub fn with_project_instructions(base: String, instructions: Option<&str>) -> String {
    match instructions.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => format!("{base}\n\n## Project instructions\n{text}"),
        None => base,
    }
}

/// The system-prompt section that tells the model which orders exist. Built
/// from `COMMANDS` and `FAMILIES`, in table order, with no data that changes
/// between turns (the same language gives the same bytes). The description text
/// comes from Fluent; the mode list comes from `PICKER_MODES`.
///
/// One line per family, with its subcommands in parentheses, and one line per
/// loose order. The shortcuts are not listed: `/effort` is `/model effort`, and
/// the family line already says so.
pub fn commands_prompt_section(lang: &unic_langid::LanguageIdentifier) -> String {
    commands_prompt_section_for(lang, COMMANDS, crate::tui::command_families::FAMILIES)
}

pub fn commands_prompt_section_for(
    lang: &unic_langid::LanguageIdentifier,
    specs: &[CommandSpec],
    families: &[crate::tui::command_families::CommandFamily],
) -> String {
    use crate::tui::command_families::{is_daily, DAILY_ORDERS};

    let mut out = String::from(crate::tui::i18n::t_simple(lang, "prompt-commands-intro"));
    out.push('\n');
    let desc_of = |name: &str| {
        specs
            .iter()
            .find(|spec| spec.name == name)
            .map(|spec| crate::tui::i18n::t_simple(lang, spec.desc).to_string())
            .unwrap_or_default()
    };
    // What a family still groups once the daily orders are out: they are listed
    // by their own name, and a family that repeated them would cost two lines
    // and two places to keep in step.
    let grouped_by = |name: &str| -> Vec<&'static str> {
        families
            .iter()
            .find(|family| family.name == name)
            .map(|family| {
                family
                    .subcommands
                    .iter()
                    .filter(|sub| sub.row == family.name || !is_daily(sub.row))
                    .map(|sub| sub.sub)
                    .collect()
            })
            .unwrap_or_default()
    };
    let write_row = |out: &mut String, spec: &CommandSpec, grouped: &[&str]| {
        let mut names = format!("/{}", spec.name);
        for alias in spec.tokens().skip(1) {
            names.push_str(&format!(", /{alias}"));
        }
        if !grouped.is_empty() {
            names.push_str(&format!(" ({})", grouped.join(", ")));
        }
        let mut notes: Vec<String> = Vec::new();
        if spec.needs_server {
            notes.push(crate::tui::i18n::t_simple(lang, "prompt-commands-needs-server").to_string());
        }
        if spec.next_turn {
            notes.push(crate::tui::i18n::t_simple(lang, "prompt-commands-next-turn").to_string());
        }
        let note = if notes.is_empty() {
            String::new()
        } else {
            format!(" [{}]", notes.join("; "))
        };
        out.push_str(&format!(
            "- {names} — {}{note}\n",
            crate::tui::i18n::t_simple(lang, spec.desc)
        ));
    };

    let mut listed: Vec<&'static str> = Vec::new();
    // The rare spellings a family still groups are taught inside the family's
    // line, so they never get a line of their own further down.
    let mark_grouped = |listed: &mut Vec<&'static str>, name: &str| {
        if let Some(family) = families.iter().find(|family| family.name == name) {
            listed.extend(
                family
                    .subcommands
                    .iter()
                    .filter(|sub| sub.row == family.name || !is_daily(sub.row))
                    .map(|sub| sub.row),
            );
        }
    };
    // First what a person types every day, under the name it has everywhere.
    for name in DAILY_ORDERS {
        let Some(spec) = specs.iter().find(|spec| spec.name == *name) else {
            continue;
        };
        write_row(&mut out, spec, &grouped_by(name));
        listed.push(spec.name);
        mark_grouped(&mut listed, name);
    }
    // Then the families, with the rare spellings they still group.
    for family in families {
        if listed.contains(&family.name) {
            continue;
        }
        let grouped = grouped_by(family.name);
        let subs = if grouped.is_empty() {
            String::new()
        } else {
            format!(" ({})", grouped.join(", "))
        };
        out.push_str(&format!(
            "- /{}{subs} — {}\n",
            family.name,
            desc_of(family.name)
        ));
        listed.push(family.name);
        mark_grouped(&mut listed, family.name);
    }
    // Then the loose orders, which overlap with nothing.
    for spec in specs {
        if listed.contains(&spec.name) {
            continue;
        }
        write_row(&mut out, spec, &[]);
    }
    let modes = crate::tui::session_mode::PICKER_MODES.join(", ");
    out.push_str(
        &crate::tui::i18n::t(lang, "prompt-commands-modes", &[("modes", &modes)]).to_string(),
    );
    out
}

pub fn slash_menu_query(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }

    let rest = &trimmed[1..];
    if rest.chars().any(char::is_whitespace) {
        return None;
    }

    Some(rest)
}

pub fn normalize_inline_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn truncate_inline(value: &str, max_chars: usize) -> String {
    let normalized = normalize_inline_text(value);
    if display_width(&normalized) <= max_chars {
        return normalized;
    }
    truncate_display_text(&normalized, max_chars)
}

pub fn humanize_age(rfc3339: &str, lang: &unic_langid::LanguageIdentifier) -> String {
    let Ok(dt) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return crate::tui::i18n::t_simple(lang, "duration-unknown").to_string();
    };
    let now = chrono::Utc::now();
    let diff = now.signed_duration_since(dt.with_timezone(&chrono::Utc));

    if diff.num_seconds() < 60 {
        crate::tui::i18n::t_simple(lang, "duration-now").to_string()
    } else if diff.num_minutes() < 60 {
        crate::tui::i18n::t(
            lang,
            "duration-minutes-ago",
            &[("minutes", &diff.num_minutes())],
        )
        .to_string()
    } else if diff.num_hours() < 24 {
        crate::tui::i18n::t(lang, "duration-hours-ago", &[("hours", &diff.num_hours())]).to_string()
    } else {
        crate::tui::i18n::t(lang, "duration-days-ago", &[("days", &diff.num_days())]).to_string()
    }
}

pub fn provider_kind_label(value: &str) -> &'static str {
    match value.trim().to_lowercase().as_str() {
        "llamacpp" => "llama.cpp",
        "lmstudio" => "LM Studio",
        "ollama" => "Ollama",
        "openai_compat" => "OpenAI-compatible",
        "anthropic_compat" => "Anthropic-compatible",
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        "minimax" => "MiniMax",
        _ => "Provider",
    }
}

pub fn metadata_needs_refresh(
    session_name: &str,
    session_preview: Option<&str>,
    first_user: &str,
) -> bool {
    let normalized_name = normalize_inline_text(session_name).to_lowercase();
    let raw_title = normalize_inline_text(&truncate_inline(first_user, 60)).to_lowercase();
    let title_is_valid = blazer_core::sanitize_session_title(session_name).is_some();
    let preview_is_valid = session_preview
        .and_then(blazer_core::sanitize_session_preview)
        .is_some();
    normalized_name.is_empty()
        || !title_is_valid
        || normalized_name == "new conversation"
        || normalized_name == "nueva conversación"
        || normalized_name == "nuevo chat"
        || normalized_name == "blazer session"
        || normalized_name.starts_with("blazer session ")
        || normalized_name == raw_title
        || !preview_is_valid
}

/// Extract `<TAG>…</TAG>` content, tolerant of the sloppiness a local model
/// (e.g. qwen) emits: any case (`<title>`, `<Title>`), inner whitespace
/// (`< TITLE >`), and leaked reasoning before the real tag. Matches on a
/// lowercased view but returns the slice from the original. Mirrors the
/// server-side parser in blazer-server (kept in sync).
pub fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let tag_lower = tag.to_lowercase();
    let lower = raw.to_lowercase();
    let bytes = lower.as_bytes();

    let find_tag = |from: usize, closing: bool| -> Option<(usize, usize)> {
        let mut i = from;
        while let Some(rel) = lower[i..].find('<') {
            let lt = i + rel;
            let mut j = lt + 1;
            let mut saw_slash = false;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                saw_slash = true;
                j += 1;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
            }
            if saw_slash == closing && lower[j..].starts_with(&tag_lower) {
                let mut k = j + tag_lower.len();
                while k < bytes.len() && (bytes[k] as char).is_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'>' {
                    return Some((lt, k + 1));
                }
            }
            i = lt + 1;
        }
        None
    };

    let (_open_lt, open_end) = find_tag(0, false)?;
    let (close_lt, _close_end) = find_tag(open_end, true)?;
    // `open_end`/`close_lt` index into `lower`; to_lowercase() can change byte length
    // ('İ' U+0130 → "i̇"), so with multi-byte content the raw slice could land mid-char
    // and panic the TUI. Prefer the original slice when offsets align, else the
    // boundary-safe lowercased one. (Kept in sync with blazer-server::util, fixed in 649509b.)
    let content = match raw.get(open_end..close_lt) {
        Some(s) => normalize_inline_text(s),
        None => normalize_inline_text(&lower[open_end..close_lt]),
    };
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

/// Parsed form of the `/exa` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum ExaCommand {
    Set(String),
    Clear,
    Status,
}

/// Parse `/exa [<key> | clear]`. No argument → `Status`.
pub fn parse_exa_command(cmd: &str) -> ExaCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => ExaCommand::Status,
        Some("clear") | Some("--clear") => ExaCommand::Clear,
        Some(key) => ExaCommand::Set(key.to_string()),
    }
}

/// Parsed form of the `/login` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum LoginCommand {
    /// `(username, password)` — both present.
    Credentials(String, String),
    /// Missing username or password → show usage.
    Usage,
}

/// Parse `/login <username> <password...>`. The password is the remainder of the
/// line (after the first space following the username) so it may contain spaces.
/// No username or no password → `Usage`.
pub fn parse_login_command(cmd: &str) -> LoginCommand {
    let rest = cmd.trim();
    // Strip the `/login` token plus the following whitespace.
    let rest = rest
        .strip_prefix("/login")
        .map(str::trim_start)
        .unwrap_or(rest);
    let mut it = rest.splitn(2, char::is_whitespace);
    let user = it.next().unwrap_or("").trim();
    let pass = it.next().unwrap_or("").trim();
    if user.is_empty() || pass.is_empty() {
        LoginCommand::Usage
    } else {
        LoginCommand::Credentials(user.to_string(), pass.to_string())
    }
}

/// Mask a secret for display: only the last 4 characters survive.
pub fn mask_secret(key: &str) -> String {
    let key = key.trim();
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 4 {
        return "…".repeat(chars.len().max(1));
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("…{}", tail)
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContextCommand {
    Set(u32),
    Clear,
    Status,
    Invalid,
}

/// Parse `/context [<N> | clear]` (alias `/ctx`). No arg → Status. N must be > 0.
pub fn parse_context_command(cmd: &str) -> ContextCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => ContextCommand::Status,
        Some("clear") => ContextCommand::Clear,
        Some(n) => match n.parse::<u32>() {
            Ok(v) if v > 0 => ContextCommand::Set(v),
            _ => ContextCommand::Invalid,
        },
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum MaxOutputCommand {
    Set(u32),
    Clear,
    Status,
    Invalid,
}

/// Parse `/maxoutput [<N> | clear]` (alias `/mo`). No arg → Status. N must be > 0.
pub fn parse_maxoutput_command(cmd: &str) -> MaxOutputCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => MaxOutputCommand::Status,
        Some("clear") => MaxOutputCommand::Clear,
        Some(n) => match n.parse::<u32>() {
            Ok(v) if v > 0 => MaxOutputCommand::Set(v),
            _ => MaxOutputCommand::Invalid,
        },
    }
}

/// Parsed form of the `/skills` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum SkillsCommand {
    /// No argument — report the current state.
    Status,
    /// `on` / `off`.
    Set(bool),
    /// Anything else — show usage.
    Invalid,
}

/// Parse `/skills [on|off]` (alias `/sk`). No arg → Status.
///
/// Deliberately narrow: `true`/`false`/`1`/`0` are NOT accepted. This flag
/// blinds the agent to its own skills, so the word the user types has to be
/// the word the message back reports — an "off" that silently parsed a typo
/// as "on" would be the worst possible failure here.
pub fn parse_skills_command(cmd: &str) -> SkillsCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => SkillsCommand::Status,
        Some(arg) => match arg.to_ascii_lowercase().as_str() {
            "on" => SkillsCommand::Set(true),
            "off" => SkillsCommand::Set(false),
            _ => SkillsCommand::Invalid,
        },
    }
}

#[cfg(test)]
mod skills_command_tests {
    use super::{parse_skills_command, SkillsCommand};

    #[test]
    fn no_argument_reports_status() {
        assert_eq!(parse_skills_command("/skills"), SkillsCommand::Status);
        assert_eq!(parse_skills_command("/sk"), SkillsCommand::Status);
        assert_eq!(parse_skills_command("  /skills   "), SkillsCommand::Status);
    }

    #[test]
    fn on_and_off_parse_case_insensitively() {
        assert_eq!(parse_skills_command("/skills on"), SkillsCommand::Set(true));
        assert_eq!(
            parse_skills_command("/skills OFF"),
            SkillsCommand::Set(false)
        );
        assert_eq!(parse_skills_command("/sk On"), SkillsCommand::Set(true));
    }

    #[test]
    fn anything_else_is_invalid_rather_than_a_guess() {
        // A typo must not silently pick a side: "of" is not "off".
        assert_eq!(parse_skills_command("/skills of"), SkillsCommand::Invalid);
        assert_eq!(parse_skills_command("/skills true"), SkillsCommand::Invalid);
        assert_eq!(parse_skills_command("/skills 1"), SkillsCommand::Invalid);
        assert_eq!(
            parse_skills_command("/skills enable"),
            SkillsCommand::Invalid
        );
    }
}

#[cfg(test)]
mod ask_command_tests {
    use super::{build_ask_message, parse_ask_command};

    #[test]
    fn parses_profile_and_multiword_question() {
        let (profile, question) = parse_ask_command("/ask foo bar baz").expect("should parse");
        assert_eq!(profile, "foo");
        assert_eq!(question, "bar baz");
    }

    #[test]
    fn parses_with_short_alias_and_real_world_question() {
        let (profile, question) =
            parse_ask_command("/a oracle_deepseek What's the best way to detect concurrency bugs?")
                .expect("should parse");
        assert_eq!(profile, "oracle_deepseek");
        assert_eq!(question, "What's the best way to detect concurrency bugs?");
    }

    #[test]
    fn missing_question_returns_usage_error() {
        let err = parse_ask_command("/ask foo").expect_err("should error");
        assert!(err.contains("usage:"), "expected usage hint, got: {}", err);
    }

    #[test]
    fn missing_all_args_returns_usage_error() {
        let err = parse_ask_command("/ask").expect_err("should error");
        assert!(err.contains("usage:"), "expected usage hint, got: {}", err);
    }

    #[test]
    fn build_message_uses_expected_template() {
        let msg = build_ask_message("oracle_deepseek", "Why is the sky blue?");
        assert!(msg.starts_with("[oracle request"));
        assert!(msg.contains("profile: oracle_deepseek"));
        assert!(msg.contains("task: Why is the sky blue?"));
        assert!(msg.contains("summarize"));
    }
}

#[cfg(test)]
mod exa_command_tests {
    use super::*;

    #[test]
    fn parse_exa_set() {
        assert!(
            matches!(parse_exa_command("/exa exa-abc123"), ExaCommand::Set(k) if k == "exa-abc123")
        );
    }

    #[test]
    fn parse_exa_status_when_no_arg() {
        assert!(matches!(parse_exa_command("/exa"), ExaCommand::Status));
    }

    #[test]
    fn parse_exa_clear() {
        assert!(matches!(parse_exa_command("/exa clear"), ExaCommand::Clear));
    }

    #[test]
    fn mask_secret_shows_last_four() {
        assert_eq!(mask_secret("exa-abcd1234"), "…1234");
    }

    #[test]
    fn mask_secret_short_key_fully_masked() {
        assert_eq!(mask_secret("ab"), "……");
    }
}

#[cfg(test)]
mod login_command_tests {
    use super::{parse_login_command, LoginCommand};

    #[test]
    fn parses_username_and_password() {
        assert_eq!(
            parse_login_command("/login admin hunter2"),
            LoginCommand::Credentials("admin".into(), "hunter2".into())
        );
    }

    #[test]
    fn password_may_contain_spaces() {
        assert_eq!(
            parse_login_command("/login admin correct horse battery"),
            LoginCommand::Credentials("admin".into(), "correct horse battery".into())
        );
    }

    #[test]
    fn missing_password_is_usage() {
        assert_eq!(parse_login_command("/login admin"), LoginCommand::Usage);
        assert_eq!(parse_login_command("/login"), LoginCommand::Usage);
        assert_eq!(parse_login_command("/login   "), LoginCommand::Usage);
    }
}

#[cfg(test)]
mod context_command_tests {
    use super::{parse_context_command, ContextCommand};

    #[test]
    fn parse_context_set() {
        assert!(matches!(
            parse_context_command("/context 131072"),
            ContextCommand::Set(131072)
        ));
        assert!(matches!(
            parse_context_command("/ctx 8000"),
            ContextCommand::Set(8000)
        ));
    }

    #[test]
    fn parse_context_clear() {
        assert!(matches!(
            parse_context_command("/context clear"),
            ContextCommand::Clear
        ));
    }

    #[test]
    fn parse_context_status_when_no_arg() {
        assert!(matches!(
            parse_context_command("/context"),
            ContextCommand::Status
        ));
    }

    #[test]
    fn parse_context_rejects_garbage() {
        assert!(matches!(
            parse_context_command("/context abc"),
            ContextCommand::Invalid
        ));
        assert!(matches!(
            parse_context_command("/context 0"),
            ContextCommand::Invalid
        ));
    }
}

#[cfg(test)]
mod maxoutput_command_tests {
    use super::{parse_maxoutput_command, MaxOutputCommand};

    #[test]
    fn parse_maxoutput_set() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput 8192"),
            MaxOutputCommand::Set(8192)
        ));
        assert!(matches!(
            parse_maxoutput_command("/mo 4096"),
            MaxOutputCommand::Set(4096)
        ));
    }

    #[test]
    fn parse_maxoutput_clear() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput clear"),
            MaxOutputCommand::Clear
        ));
    }

    #[test]
    fn parse_maxoutput_status_when_no_arg() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput"),
            MaxOutputCommand::Status
        ));
    }

    #[test]
    fn parse_maxoutput_rejects_garbage() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput abc"),
            MaxOutputCommand::Invalid
        ));
        assert!(matches!(
            parse_maxoutput_command("/maxoutput 0"),
            MaxOutputCommand::Invalid
        ));
    }
}

#[cfg(test)]
mod meta_tag_tests {
    use super::extract_meta_tag;

    #[test]
    fn tolerant_to_case_whitespace_and_reasoning() {
        assert_eq!(
            extract_meta_tag("<META><TITLE>Fix it</TITLE></META>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("<title>Fix it</title>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("<Title>Fix it</Title>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("< TITLE >Fix it</ TITLE >", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("Let me think… <META><TITLE>Real</TITLE></META>", "TITLE").as_deref(),
            Some("Real")
        );
        assert_eq!(extract_meta_tag("no tags here", "TITLE"), None);
    }

    // Bug: extract_meta_tag found the tag span on `raw.to_lowercase()` but sliced `raw`
    // with those offsets. to_lowercase() can change byte length ('İ' U+0130 → "i̇"), so
    // with multi-byte content the raw slice landed mid-char and panicked the TUI.
    #[test]
    fn no_panic_when_lowercase_changes_byte_length() {
        let got = extract_meta_tag("İ<title>áéíóú</title>", "title");
        assert!(got.is_some(), "should extract without panicking: {got:?}");
        assert!(got.unwrap().contains('á'));
    }
}

#[cfg(test)]
mod goal_command_tests {
    use super::*;

    #[test]
    fn parse_goal_command_extracts_the_objective() {
        assert_eq!(
            parse_goal_command("/goal Add OAuth login and logout"),
            Ok("Add OAuth login and logout".to_string())
        );
    }

    #[test]
    fn parse_goal_command_short_alias_works() {
        assert_eq!(
            parse_goal_command("/g Fix the flaky test"),
            Ok("Fix the flaky test".to_string())
        );
    }

    #[test]
    fn parse_goal_command_trims_whitespace() {
        assert_eq!(
            parse_goal_command("/goal   Add login   "),
            Ok("Add login".to_string())
        );
    }

    #[test]
    fn parse_goal_command_empty_is_an_error() {
        assert!(parse_goal_command("/goal").is_err());
        assert!(parse_goal_command("/goal   ").is_err());
    }

    #[test]
    fn build_goal_activation_message_mentions_activate_goal_and_the_objective() {
        let msg = build_goal_activation_message("Add OAuth login");
        assert!(msg.contains("Add OAuth login"));
        assert!(msg.contains("activate_goal"));
        assert!(msg.contains("hard_conditions"));
        assert!(msg.contains("soft_criteria"));
    }
}

/// Replace the value of a `token=` query parameter with a masked stand-in.
///
/// The chat transcript is written to `conversation.jsonl` and `/sync push`
/// uploads it, so anything printed there leaves the machine. A URL is still
/// useful to see — host, path, whether a token is attached at all — but its
/// credential is not, and `mask_secret` keeps the last four characters so two
/// tokens can still be told apart.
pub fn redact_url_token(url: &str) -> String {
    let Some(at) = url.find("token=") else {
        return url.to_string();
    };
    let value_start = at + "token=".len();
    let value_end = url[value_start..]
        .find('&')
        .map(|offset| value_start + offset)
        .unwrap_or(url.len());
    format!(
        "{}{}{}",
        &url[..value_start],
        mask_secret(&url[value_start..value_end]),
        &url[value_end..]
    )
}

/// `COMMANDS` is the only door into the dispatchers: on submit, the first token
/// is looked up here, and anything that misses is sent to the model as plain
/// text. So a command can be written, tested and wired into the queue and still
/// be unreachable, because nobody added its row to the table — which is exactly
/// what happened to `/models`, `/search` and `/lang`. The reverse
/// also happened: `/paste` had a row, a menu entry and a queue rule, and no arm
/// anywhere, so choosing it did nothing.
///
/// These two tests close both directions. They read the dispatcher sources at
/// compile time, which is crude, but the alternative is asking Rust to
/// enumerate its own match arms, and it can't.
#[cfg(test)]
mod command_wiring_tests {
    use super::{
        resolve_command_spec, resolve_command_token, CommandDispatcher, CommandHandler,
        CommandWhenBusy, SyncCommand, COMMANDS,
    };
    use crate::tui::app_session_state::{
        command_bypasses_ready_gate, command_needs_async, slash_command_is_ui_only,
    };

    /// Every spelling of every row reaches that row. Aliases are not second
    /// commands: `/lm` and `/model` must behave identically.
    #[test]
    fn every_row_is_reachable_by_its_name_and_every_alias() {
        let mut seen: Vec<&str> = Vec::new();
        for spec in COMMANDS {
            for token in spec.tokens() {
                assert!(
                    !seen.contains(&token),
                    "/{token} is claimed by two rows, so one of them is unreachable"
                );
                seen.push(token);
                assert_eq!(
                    resolve_command_token(&format!("/{token}")),
                    Some(spec.name),
                    "/{token} must resolve to {}",
                    spec.name
                );
            }
        }
    }

    /// The typed text is lowercased before the lookup, so /Model is /model.
    #[test]
    fn a_command_is_case_insensitive() {
        assert_eq!(resolve_command_token("/Model"), Some("model"));
        assert_eq!(resolve_command_token("/LM"), Some("model"));
        assert_eq!(resolve_command_token("/SK"), Some("sk"));
        assert_eq!(resolve_command_token("/Conectores"), Some("extras"));
        assert_eq!(resolve_command_token("/?"), Some("help"));
        assert_eq!(resolve_command_spec("/Model").map(|spec| spec.name), Some("model"));
    }

    /// The three classes the old hand-written lists encoded. Pinned by
    /// example so a reclassification shows up as a failing test.
    #[test]
    fn the_three_busy_classes_are_what_they_were() {
        // Screen-only: runs at once.
        assert_eq!(
            resolve_command_spec("/thinking").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::Immediate)
        );
        assert_eq!(
            resolve_command_spec("/provider").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::Immediate)
        );
        // Interacts with the turn: waits for it.
        assert_eq!(
            resolve_command_spec("/compact").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::WaitTurn)
        );
        assert_eq!(
            resolve_command_spec("/revert").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::WaitTurn)
        );
        // Waits, but drains out of the queue mid-turn.
        assert_eq!(
            resolve_command_spec("/context").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::WaitWithoutBlocking)
        );
        assert_eq!(
            resolve_command_spec("/login").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::WaitWithoutBlocking)
        );
    }

    /// The router's decisions are the row's fields, not a second list.
    #[test]
    fn the_router_reads_the_row() {
        for spec in COMMANDS {
            let token = format!("/{}", spec.name);
            assert_eq!(
                command_needs_async(&token),
                spec.handler.dispatcher() == CommandDispatcher::Async,
                "{token}: async route disagrees with its handler"
            );
            assert_eq!(
                slash_command_is_ui_only(&token),
                spec.when_busy == CommandWhenBusy::Immediate,
                "{token}: immediate route disagrees with its row"
            );
            assert_eq!(
                command_bypasses_ready_gate(&token),
                spec.when_busy == CommandWhenBusy::WaitWithoutBlocking,
                "{token}: queue bypass disagrees with its row"
            );
        }
    }

    /// Every row carries a real handler, and the dispatchers match those
    /// variants exhaustively (the compiler refuses an unhandled variant). The
    /// old test searched the source text for "/name"; this one asks the table
    /// and the router the same question the runtime asks.
    #[test]
    fn every_row_reaches_a_real_dispatcher() {
        for spec in COMMANDS {
            match spec.handler {
                CommandHandler::Sync(handler) => {
                    // A sync row must not be routed to the async dispatcher.
                    assert_eq!(spec.handler.dispatcher(), CommandDispatcher::Sync);
                    // The enum has one variant per arm; this assertion keeps
                    // the match below exhaustive and non-empty.
                    assert!(matches!(
                        handler,
                        SyncCommand::Clear
                            | SyncCommand::New
                            | SyncCommand::FamilyHelp
                            | SyncCommand::Tools
                            | SyncCommand::Coauthor
                            | SyncCommand::Mode
                            | SyncCommand::Model
                            | SyncCommand::Effort
                            | SyncCommand::Search
                            | SyncCommand::Provider
                            | SyncCommand::Apiformat
                            | SyncCommand::Server
                            | SyncCommand::Usage
                            | SyncCommand::Status
                            | SyncCommand::Recap
                            | SyncCommand::Review
                            | SyncCommand::Key
                            | SyncCommand::Probe
                            | SyncCommand::Todo
                            | SyncCommand::Skill
                            | SyncCommand::Permissions
                            | SyncCommand::Extras
                            | SyncCommand::Cost
                            | SyncCommand::Thinking
                            | SyncCommand::Attach
                            | SyncCommand::Sessions
                            | SyncCommand::Rewind
                            | SyncCommand::Fork
                            | SyncCommand::Btw
                            | SyncCommand::Models
                            | SyncCommand::Generation
                            | SyncCommand::Agents
                            | SyncCommand::Ask
                            | SyncCommand::Goal
                            | SyncCommand::ComputerUse
                            | SyncCommand::Browser
                            | SyncCommand::Script
                            | SyncCommand::Sk
                            | SyncCommand::Exa
                            | SyncCommand::Help
                            | SyncCommand::Theme
                            | SyncCommand::Matrix
                            | SyncCommand::Lang
                            | SyncCommand::Remote
                            | SyncCommand::Take
                            | SyncCommand::Peers
                            | SyncCommand::Deck
                            | SyncCommand::Dictation
                    ));
                }
                CommandHandler::Async(_) => {
                    assert_eq!(spec.handler.dispatcher(), CommandDispatcher::Async);
                }
            }
        }
    }

    /// `/review` is the order Codex and opencode carry: a second pair of eyes
    /// on the current diff. It is a loose order with a real handler, and it
    /// runs at once — it is a side call, so a turn in flight is no reason to
    /// make the person wait for it (03-12, block A).
    #[test]
    fn review_is_a_row_with_its_own_handler() {
        let spec = resolve_command_spec("/review").expect("/review is a row");
        assert_eq!(spec.name, "review");
        assert_eq!(spec.handler, CommandHandler::Sync(SyncCommand::Review));
        assert_eq!(
            spec.when_busy,
            CommandWhenBusy::Immediate,
            "a side call does not wait for the turn"
        );
        assert!(
            crate::tui::command_families::family_of("/review").is_none(),
            "no family: it is an order of its own"
        );
        assert!(
            !spec.next_turn && !spec.needs_server,
            "it changes nothing the running turn depends on, and it needs no server"
        );
    }

    /// `/skill` used to queue while `/skills` did not, because the lists
    /// compared the typed text. Both names now share one row and one class.
    #[test]
    fn skill_behaves_like_skills_while_busy() {
        assert_eq!(
            resolve_command_spec("/skill").map(|spec| spec.when_busy),
            Some(CommandWhenBusy::Immediate)
        );
        assert_eq!(
            slash_command_is_ui_only("/skill"),
            slash_command_is_ui_only("/skills")
        );
    }
}

#[cfg(test)]
mod command_prompt_tests {
    use super::{
        commands_prompt_section, commands_prompt_section_for, looks_like_slash_command,
        suggest_command, unknown_command_reply, CommandHandler, CommandSpec, CommandWhenBusy,
        SyncCommand, COMMANDS,
    };
    use crate::tui::command_families::FAMILIES;
    use crate::tui::i18n::{lang_en, lang_es};
    use crate::tui::session_mode::PICKER_MODES;

    const TEST_COMMAND: CommandSpec = CommandSpec {
        name: "zztest",
        short: "zt",
        aliases: &[],
        desc: "cmddesc-help",
        when_busy: CommandWhenBusy::Immediate,
        needs_server: false,
        next_turn: false,
        handler: CommandHandler::Sync(SyncCommand::Help),
    };

    #[test]
    fn the_section_is_built_from_the_table() {
        let section = commands_prompt_section_for(&lang_es(), &[TEST_COMMAND], &[]);
        assert!(section.contains("/zztest"), "{section}");
        assert!(section.contains("/zt"), "the alias must be listed: {section}");
        assert!(section.contains("Mostrar comandos disponibles"), "{section}");
    }

    /// Whether the section gives this order a line of its own. The boundary
    /// matters: `/mo` is a substring of `/model`, not a line.
    fn has_own_line(section: &str, name: &str) -> bool {
        [" ", ",", " ("]
            .iter()
            .any(|separator| section.contains(&format!("- /{name}{separator}")))
    }

    /// The orders typed every day, spelled the way Claude Code, Codex, opencode
    /// and Vibe spell them. This is the spec, written out on purpose: the table
    /// in `command_families` may only agree with it.
    const DAILY: &[&str] = &[
        "compact", "clear", "new", "sessions", "model", "status", "cost", "usage", "context",
        "help", "agents", "mcp", "rewind",
    ];

    /// The slash-command list is the one piece of the TUI's prompt that
    /// `prompt_breakdown` (blazer-core) cannot see: the client appends it to the
    /// base prompt before handing it to the builder, so it is missing from the
    /// table that weighs the rest. It is paid on every conversation, so it gets
    /// the same kind of ceiling.
    ///
    /// Measured 2026-12-05: 2.842 bytes. Raise the number on purpose, with the
    /// reason in the same commit. Raised to 3_150 for `/btw` (lote 150): one
    /// loose order is one row here, and the margin is worth the 115 bytes.
    #[test]
    fn the_command_section_stays_under_its_ceiling() {
        const CEILING_BYTES: usize = 3_150;
        for lang in [lang_es(), lang_en()] {
            let section = commands_prompt_section(&lang);
            assert!(
                section.len() <= CEILING_BYTES,
                "the command section is {} bytes, ceiling {CEILING_BYTES}: every \
                 conversation pays it",
                section.len()
            );
        }
    }

    /// Grouping is for the rare ones. What the person types every day is listed
    /// by its own name — the name the other harnesses use — and is not buried in
    /// a family's parentheses (journal of 03-12: «una cosa es agrupar y otra
    /// cosa es hacer lo que te da la gana con lo del slash de session»).
    #[test]
    fn the_daily_orders_are_listed_by_their_own_name() {
        for lang in [lang_es(), lang_en()] {
            let section = commands_prompt_section(&lang);
            for name in DAILY {
                assert!(
                    has_own_line(&section, name),
                    "/{name} is a daily order and must get its own line: {section}"
                );
            }
            // And the family that used to hold them no longer repeats them.
            assert!(
                !section.contains("/conv"),
                "the session family is gone: {section}"
            );
            // Renaming is a key inside `/sessions` now, not an order the
            // coordinator has to know about: a model told about `/rename`
            // would offer a line that answers nothing (03-12).
            assert!(
                !section.contains("/rename") && !section.contains("/rn"),
                "renaming is not an order any more: {section}"
            );
        }
    }

    /// Two lists could drift: the one the other harnesses agree on, written out
    /// here as the spec, and the one the code reads.
    #[test]
    fn the_daily_list_is_the_one_written_down_here() {
        let mut from_code: Vec<&str> = crate::tui::command_families::DAILY_ORDERS.to_vec();
        from_code.sort_unstable();
        let mut spec: Vec<&str> = DAILY.to_vec();
        spec.sort_unstable();
        assert_eq!(from_code, spec);
    }

    /// Every row lands in the prompt once: an order with no line and no family
    /// is unreachable from the prompt, and one listed twice costs a line on
    /// every request.
    #[test]
    fn every_order_is_listed_once() {
        for lang in [lang_es(), lang_en()] {
            let section = commands_prompt_section(&lang);
            for spec in COMMANDS {
                let lines = section
                    .lines()
                    .filter(|line| {
                        [" ", ",", " ("]
                            .iter()
                            .any(|sep| line.starts_with(&format!("- /{}{sep}", spec.name)))
                    })
                    .count();
                let is_member = FAMILIES
                    .iter()
                    .any(|family| family.subcommands.iter().any(|sub| sub.row == spec.name));
                let is_family = FAMILIES.iter().any(|family| family.name == spec.name);
                let own_line = is_family || !is_member || DAILY.contains(&spec.name);
                let expected = usize::from(own_line);
                assert_eq!(
                    lines, expected,
                    "/{} is listed {lines} times: {section}",
                    spec.name
                );
            }
        }
    }

    /// A family is one line with its subcommands, a loose order is one line,
    /// and a shortcut is no line at all — `/effort` is `/model effort`, and the
    /// family line already says so. This is where the old ~1 000 tokens went.
    #[test]
    fn families_and_loose_orders_are_listed_and_shortcuts_are_not() {
        for lang in [lang_es(), lang_en()] {
            let section = commands_prompt_section(&lang);
            for family in FAMILIES {
                assert!(
                    has_own_line(&section, family.name),
                    "{} is missing: {section}",
                    family.name
                );
                for sub in family.subcommands {
                    assert!(
                        section.contains(sub.sub),
                        "{} {} is missing: {section}",
                        family.name,
                        sub.sub
                    );
                }
            }
            for spec in COMMANDS {
                let is_family = FAMILIES.iter().any(|family| family.name == spec.name);
                let is_member = FAMILIES.iter().any(|family| {
                    family
                        .subcommands
                        .iter()
                        .any(|candidate| candidate.row == spec.name)
                });
                // A daily order gets its line even when a family also reaches
                // it: that is the whole point of 03-12.
                if is_family || !is_member || DAILY.contains(&spec.name) {
                    assert!(
                        has_own_line(&section, spec.name),
                        "/{} is missing from the prompt: {section}",
                        spec.name
                    );
                } else {
                    assert!(
                        !has_own_line(&section, spec.name),
                        "/{} is a shortcut and must not get its own line: {section}",
                        spec.name
                    );
                }
            }
        }
    }

    /// The names people already have in their fingers are the ones that must
    /// not be advertised: they are spellings of a family member.
    #[test]
    fn the_daily_shortcuts_are_not_advertised() {
        let section = commands_prompt_section(&lang_es());
        for shortcut in ["lm", "mods", "ctx", "uso", "spend", "cmp", "ls", "tm", "mo"] {
            assert!(
                !has_own_line(&section, shortcut),
                "/{shortcut} is a shortcut and must not be in the prompt: {section}"
            );
        }
    }

    #[test]
    fn the_section_is_identical_in_two_consecutive_builds() {
        for lang in [lang_es(), lang_en()] {
            let first = commands_prompt_section(&lang);
            let second = commands_prompt_section(&lang);
            assert_eq!(first, second, "the cached prefix must not move");
        }
    }

    #[test]
    fn the_mode_line_comes_from_the_picker() {
        let section = commands_prompt_section(&lang_es());
        for mode in PICKER_MODES {
            assert!(
                section.contains(mode),
                "mode {mode} is missing from the prompt: {section}"
            );
        }
        assert!(
            section.contains("auto"),
            "the model used to think auto did not exist: {section}"
        );
    }

    /// The section rides in every request, so it must stay a section and not a
    /// second manual. Spanish is the longer of the two: grouping the orders cut
    /// it from 4 025 bytes to a third (2 400), and giving the daily orders their
    /// own line on 03-12 (eight lines: `/compact`, `/clear`, `/new`, `/sessions`,
    /// `/cost`, `/usage`, `/context`, `/rewind`) brought it to 2 760. This pins
    /// that, so the next order has to pay for itself.
    #[test]
    fn the_section_stays_small() {
        let section = commands_prompt_section(&lang_es());
        eprintln!("command prompt section: {} bytes", section.len());
        // 2_850 until the held messages of the peers carried an order of their
        // own (`/peers`, lote 118), then 2_950 for the dictation (`/dictation`,
        // lote 143), then 3_080 for the margin (`/btw`, lote 150): one loose
        // order is one row of this section, and the ceiling moves with it rather
        // than hiding the order.
        assert!(
            section.len() < 3_100,
            "the command section grew to {} bytes",
            section.len()
        );
    }

    #[test]
    fn a_near_miss_is_corrected_without_a_turn() {
        assert_eq!(suggest_command("/mdoe"), Some("mode"));
        assert_eq!(suggest_command("/provder"), Some("provider"));
        // `/skils` is one edit away from both `/skill` and `/skills`, and a tie
        // is not guessed: one letter fewer and the answer is unique again.
        assert_eq!(suggest_command("/skils"), None);
        assert_eq!(suggest_command("/skil"), Some("skill"));
        let reply = unknown_command_reply(&lang_es(), "/mdoe").expect("a near miss is answered");
        assert!(reply.contains("/mode"), "{reply}");
        assert!(reply.contains("/mdoe"), "{reply}");
    }

    #[test]
    fn a_path_or_a_distant_word_goes_to_the_model() {
        assert_eq!(suggest_command("/etc/hosts"), None);
        assert_eq!(suggest_command("/home/user/proyectos"), None);
        assert_eq!(suggest_command("/etc"), None);
        assert_eq!(suggest_command("/foo"), None);
        assert_eq!(unknown_command_reply(&lang_es(), "/etc/hosts"), None);
    }

    #[test]
    fn a_line_with_a_key_is_recognised() {
        assert!(super::command_carries_secret("/exa sk-live-123"));
        assert!(super::command_carries_secret("/provider api-key sk-live-123"));
        assert!(super::command_carries_secret(
            "/provider remote openai sk-live-123"
        ));
        assert!(super::command_carries_secret("/login user contraseña"));
        assert!(!super::command_carries_secret("/exa"));
        assert!(!super::command_carries_secret("/exa clear"));
        assert!(!super::command_carries_secret("/provider api-key clear"));
        assert!(!super::command_carries_secret("/provider api-key"));
        assert!(!super::command_carries_secret("/provider models"));
        assert!(!super::command_carries_secret("/key exa"));
        assert!(!super::command_carries_secret("una clave en prosa"));
    }

    #[test]
    fn a_slash_line_is_command_shaped_but_a_path_is_not() {
        assert!(looks_like_slash_command("/mdoe auto"));
        assert!(looks_like_slash_command("/Model"));
        assert!(looks_like_slash_command("/?"));
        assert!(!looks_like_slash_command("/etc/hosts"));
        assert!(!looks_like_slash_command("hola /mdoe"));
    }
}

#[cfg(test)]
mod project_instructions_tests {
    use super::with_project_instructions;

    /// 07-12: «responde siempre en español» written in the project's
    /// instructions is in the terminal's prompt as well, with the heading the
    /// web uses, and after the base (the frame comes before the house rules).
    #[test]
    fn the_projects_instructions_ride_the_base_prompt() {
        let prompt = with_project_instructions(
            "You are Blazer.".to_string(),
            Some("  Responde siempre en español.\n"),
        );
        assert_eq!(
            prompt,
            "You are Blazer.\n\n## Project instructions\nResponde siempre en español."
        );
    }

    /// Nothing written, nothing paid: no heading and no sentence about a text
    /// that does not exist (DA5).
    #[test]
    fn a_project_without_instructions_leaves_the_prompt_as_it_was() {
        for empty in [None, Some(""), Some("   \n\t ")] {
            assert_eq!(
                with_project_instructions("You are Blazer.".to_string(), empty),
                "You are Blazer."
            );
        }
    }
}

#[cfg(test)]
mod redact_url_token_tests {
    use super::redact_url_token;

    // The token below is fake on purpose. This test once carried a live server
    // token, copied from a real log line, in the very commit that stopped the
    // TUI printing live tokens. Never paste a real one here: tests ship with the
    // repository.
    #[test]
    fn the_token_is_masked_and_the_rest_survives() {
        let masked = redact_url_token(
            "ws://example.invalid:8181/ws/chat?token=blazer_notARealTokenOnlyForTests_TAIL",
        );
        assert!(masked.starts_with("ws://example.invalid:8181/ws/chat?token="));
        assert!(!masked.contains("notARealTokenOnlyForTests"));
        assert!(
            masked.ends_with("TAIL"),
            "the tail stays, to tell tokens apart: {masked}"
        );
    }

    #[test]
    fn a_token_followed_by_other_params_keeps_them() {
        let masked = redact_url_token("ws://h/ws?token=secretsecret&surface=tui");
        assert!(masked.ends_with("&surface=tui"));
        assert!(!masked.contains("secretsecret"));
    }

    #[test]
    fn a_url_with_no_token_is_untouched() {
        let url = "ws://server:8181/ws/chat";
        assert_eq!(redact_url_token(url), url);
    }
}
