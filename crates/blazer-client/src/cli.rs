//! What `blazer` is before it becomes a TUI.
//!
//! Until now there was nothing here: every invocation went straight into raw
//! mode and the alternate screen, so `blazer --version` opened the full
//! interface, and outside a terminal it failed with `ENXIO` — the binary asking
//! for a TTY that was not there. That is the first thing somebody types when
//! they file a bug, so it is the first thing that has to work.
//!
//! Parsing happens BEFORE any terminal setup. Nothing in this module touches
//! the screen state, which is what lets `blazer version | cat` work.

use std::fmt::Write as _;

use blazer_common::lang::{pick, spanish};
use blazer_common::tx;

use crate::tui::utils::BLAZER_LOGO;

/// What the user asked for on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Open the interactive interface. The default, and what every invocation
    /// that existed before this module still resolves to.
    Tui {
        /// `blazer --browser`: the sessions this process starts open the
        /// agent's browser, as `/tools browser` does inside (lote 222).
        browser: bool,
        /// `blazer --computer-use`: the same for the mouse-and-screen door.
        computer_use: bool,
    },
    Version,
    Help,
    /// `blazer <comando> --help`: the page for THAT command, not the general
    /// one. Every program in a terminal answers `--help` on every subcommand.
    HelpFor(String),
    /// Look for a newer release; install it unless `check_only`.
    Update {
        check_only: bool,
    },
    /// Report on the installation so a bug report can carry facts.
    Doctor,
    /// `blazer report`: one file, safe to attach to a public issue.
    Report,
    /// `blazer run "<prompt>"`: one agent, headless.
    Run(RunOptions),
    /// `blazer agents …`: the host and the controls over its agents.
    Agents(AgentsCommand),
    /// `blazer reply <nombre> <id> --allow|--deny|--answer`.
    Reply(ReplyOptions),
    /// `blazer mcp`: the stdio MCP wrapper around the host.
    Mcp,
    /// `blazer connector …`: what a connector made for Blazer is checked with.
    Connector(ConnectorCommand),
    /// `blazer chatgpt …`: the ChatGPT subscription when the login happened on
    /// another machine.
    Chatgpt(ChatgptCommand),
    /// `blazer attach <nombre>`: open the TUI on a headless agent.
    Attach {
        name: String,
    },
}

/// What `blazer chatgpt` can do.
///
/// One order, and it exists because the official path's callback must be
/// `127.0.0.1` on the machine with the browser: a server has no browser, so
/// OpenAI's own guide for self-hosted machines says to sign in on the laptop
/// and copy the credential over. This is that copy, over the authenticated
/// channel the TUI already has, instead of `scp` and a hand-edited JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatgptCommand {
    /// Push this machine's official-path credential to a server.
    PushLogin {
        /// The server's address. Absent: the one in `client.toml`.
        server: Option<String>,
        /// `es` or `en`; the environment decides when it is absent.
        lang: Option<String>,
    },
}

/// What `blazer connector` can do. One order so far: check a connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorCommand {
    /// Connect to a connector and say in plain words what is wrong with it.
    Check {
        /// A URL of a remote connector, or the command of a local one.
        target: String,
        /// `es` or `en`; the environment decides when it is absent.
        lang: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunOptions {
    pub prompt: String,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub mode: Option<String>,
    pub profile: Option<String>,
    /// `direct` or `server`: which connection this agent uses, whatever
    /// `client.toml` says.
    pub connection: Option<String>,
    pub name: Option<String>,
    pub max_cost: Option<String>,
    pub max_steps: Option<String>,
    /// `text` (default) or `jsonl`.
    pub output: String,
    pub wait_replies: bool,
    /// `blazer run --no-coauthor`: this agent's commits do not carry the Blazer
    /// co-author line, whatever `BLAZER_COAUTHOR` says for the process.
    pub no_coauthor: bool,
    /// `blazer run --tools script`: tools this agent starts with open that a
    /// session starts without, as `/tools` opens them in the TUI.
    pub tools: Vec<String>,
    /// `blazer run --worktree <nombre>`: a git worktree of its own (encargo
    /// 272), created outside the repository under Blazer's base folder, on
    /// branch `blazer/<nombre>` from the current HEAD. Off by default; nobody
    /// is put in a worktree without asking.
    pub worktree: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentsCommand {
    Serve {
        daemon: bool,
    },
    List,
    Show {
        name: String,
    },
    Watch {
        names: Vec<String>,
        jsonl: bool,
        events: bool,
        /// Exit after the first stop.
        once: bool,
    },
    Send {
        name: String,
        message: String,
        /// Cut the call or the command in flight instead of waiting for the
        /// agent's next tool boundary.
        interrupt: bool,
        /// The permission mode from now on: a stopped agent's next turn runs in
        /// it, and a working one is judged in it from its next tool.
        mode: Option<String>,
    },
    Stop {
        name: String,
    },
    /// Give an agent another name. Its session and history do not move.
    Rename {
        name: String,
        new_name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyOptions {
    pub name: String,
    pub id: String,
    /// `allow`, `deny` or `answer`.
    pub decision: String,
    pub reason: Option<String>,
    pub answer: Option<String>,
}

/// An argument we could not make sense of, with the text to show for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub message: String,
}

/// Flags the binary itself consumes. Everything else on the command line is
/// either a subcommand or a mistake.
///
/// Slash commands inside the TUI parse their own `--flags` (`--provider`,
/// `--format`, `--api-key`…) and shell-outs build their own argv for
/// `wl-copy` and friends. None of those ever reach this function, which is why
/// they are absent here and must stay absent: adding them would make
/// `blazer --format json` look like a valid way to start the program.
const TUI_FLAGS_WITHOUT_VALUE: &[&str] = &["--demo", "--browser", "--computer-use"];
const TUI_FLAGS_WITH_VALUE: &[&str] = &["--resume", "--lang"];

/// Read the command line.
///
/// `args` is argv WITHOUT the program name. Order of resolution: a subcommand
/// in first position wins, then `--version`/`--help` anywhere (people write
/// them last as often as first), then the TUI.
pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Cli, ParseError> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();

    // A subcommand's own `--help` wins over everything it was typed next to:
    // `blazer run --help` must not complain that `run` has no prompt.
    if wants_help(&args) {
        if let Some(topic) = help_topic(&args) {
            return Ok(Cli::HelpFor(topic));
        }
    }

    if let Some(first) = args.first() {
        match *first {
            "version" => return Ok(Cli::Version),
            "help" => return Ok(Cli::Help),
            "update" | "upgrade" => {
                return Ok(Cli::Update {
                    check_only: args.iter().any(|a| *a == "--check"),
                })
            }
            "doctor" => return Ok(Cli::Doctor),
            "report" => return Ok(Cli::Report),
            "run" => return parse_run(&args[1..]),
            "agents" => return parse_agents(&args[1..]),
            "reply" => return parse_reply(&args[1..]),
            "mcp" => return Ok(Cli::Mcp),
            "connector" | "conector" => return parse_connector(&args[1..]),
            "chatgpt" => return parse_chatgpt(&args[1..]),
            "attach" => {
                let name = args.get(1).ok_or_else(|| ParseError {
                    message: tx!("`blazer attach` needs the name of the agent.", "`blazer attach` necesita el nombre del agente."),
                })?;
                return Ok(Cli::Attach {
                    name: (*name).to_string(),
                });
            }
            _ => {}
        }
    }

    // `-V` is capital by convention (`-v` means verbose in most tools, and
    // reserving it costs nothing today and keeps the option open).
    if args.iter().any(|a| *a == "--version" || *a == "-V") {
        return Ok(Cli::Version);
    }
    if args.iter().any(|a| *a == "--help" || *a == "-h") {
        return Ok(Cli::Help);
    }
    if args.iter().any(|a| *a == "--update" || *a == "--upgrade") {
        return Ok(Cli::Update {
            check_only: args.iter().any(|a| *a == "--check"),
        });
    }

    // A typo must not silently open the interface. `blazer --verison` used to
    // start the TUI as if nothing had happened, and the user found out only by
    // noticing the version was never printed.
    let mut index = 0;
    while index < args.len() {
        let arg = args[index];
        if TUI_FLAGS_WITH_VALUE.contains(&arg) {
            index += 2;
            continue;
        }
        if TUI_FLAGS_WITHOUT_VALUE.contains(&arg) {
            index += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(ParseError {
                message: tx!("Unknown option \"{arg}\".", "No conozco la opción «{arg}»."),
            });
        }
        index += 1;
    }

    // The two doors of lote 222: they open for the sessions this process
    // starts, never for the ones that arrive by another road.
    Ok(Cli::Tui {
        browser: args.iter().any(|arg| *arg == "--browser"),
        computer_use: args.iter().any(|arg| *arg == "--computer-use"),
    })
}

/// Flags whose next token is their value, so `--cwd -h` names a folder called
/// `-h` and is not a request for help.
const FLAGS_WITH_VALUE: &[&str] = &[
    "--cwd",
    "--model",
    "--provider",
    "--mode",
    "--permissions",
    "--profile",
    "--connection",
    "--name",
    "--max-cost",
    "--max-steps",
    "--output",
    "--format",
    "--reason",
    "--answer",
    "--resume",
    "--lang",
];

/// Whether the command line asks for help somewhere it is not a flag's value.
fn wants_help(args: &[&str]) -> bool {
    args.iter().enumerate().any(|(index, arg)| {
        matches!(*arg, "--help" | "-h")
            && !(index > 0 && FLAGS_WITH_VALUE.contains(&args[index - 1]))
    })
}

/// Which command's page was asked for. The plain words at the start name it —
/// `agents watch` is a page of its own — and a leading flag means nobody
/// named a command at all (that is `blazer <flags> --help`, the general help).
fn help_topic(args: &[&str]) -> Option<String> {
    let first = (*args.first()?).to_string();
    if first.starts_with('-') {
        return None;
    }
    let mut topic = first;
    if topic == "agents" || topic == "connector" || topic == "conector" {
        if let Some(second) = args.get(1).filter(|word| !word.starts_with('-')) {
            topic.push(' ');
            topic.push_str(second);
        }
    }
    Some(topic)
}

fn take_value<'a>(args: &[&'a str], index: &mut usize, flag: &str) -> Result<&'a str, ParseError> {
    *index += 1;
    args.get(*index).copied().ok_or_else(|| ParseError {
        message: tx!("`{flag}` needs a value.", "`{flag}` necesita un valor."),
    })
}

/// The tools `blazer run` can switch on for its agent, by the name `/tools`
/// uses in the TUI. The same list the host accepts
/// ([`crate::host::AGENT_OPENABLE_TOOLS`]); a list of its own is how the two
/// surfaces drift into refusing what the other one opens.
const OPENABLE_RUN_TOOLS: &[&str] = &["script", "browser", "computer-use"];

fn parse_run(args: &[&str]) -> Result<Cli, ParseError> {
    let mut options = RunOptions {
        output: "text".into(),
        ..RunOptions::default()
    };
    let mut prompt: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--cwd" => options.cwd = Some(take_value(args, &mut index, "--cwd")?.into()),
            "--model" => options.model = Some(take_value(args, &mut index, "--model")?.into()),
            "--provider" => {
                options.provider = Some(take_value(args, &mut index, "--provider")?.into())
            }
            "--mode" | "--permissions" => {
                options.mode = Some(take_value(args, &mut index, "--mode")?.into())
            }
            "--profile" => {
                options.profile = Some(take_value(args, &mut index, "--profile")?.into())
            }
            "--connection" => {
                let value = take_value(args, &mut index, "--connection")?;
                if value != "direct" && value != "server" {
                    return Err(ParseError {
                        message: tx!("unknown connection \"{value}\": use `direct` or `server`.", "conexión desconocida «{value}»: usa `direct` o `server`."
                        ),
                    });
                }
                options.connection = Some(value.into())
            }
            "--name" => options.name = Some(take_value(args, &mut index, "--name")?.into()),
            "--max-cost" => {
                options.max_cost = Some(take_value(args, &mut index, "--max-cost")?.into())
            }
            "--max-steps" => {
                options.max_steps = Some(take_value(args, &mut index, "--max-steps")?.into())
            }
            "--output" | "--format" => {
                options.output = take_value(args, &mut index, "--output")?.into()
            }
            "--wait-replies" => options.wait_replies = true,
            "--no-coauthor" => options.no_coauthor = true,
            "--worktree" => {
                options.worktree = Some(take_value(args, &mut index, "--worktree")?.into())
            }
            "--browser" | "--computer-use" => {
                // The two doors of lote 222, as their own flags: they travel
                // the same `tools` list code mode does, which is the list the
                // host opens.
                let door = if args[index] == "--browser" {
                    "browser"
                } else {
                    "computer-use"
                };
                if !options.tools.iter().any(|known| known == door) {
                    options.tools.push(door.to_string());
                }
                index += 1;
            }
            "--tools" => {
                for tool in take_value(args, &mut index, "--tools")?.split(',') {
                    let tool = tool.trim();
                    if !OPENABLE_RUN_TOOLS.contains(&tool) {
                        return Err(ParseError {
                            message: tx!("unknown tool \"{tool}\": `--tools` only turns on {}.", "herramienta desconocida «{tool}»: `--tools` solo enciende {}.",
                                OPENABLE_RUN_TOOLS.join(", ")
                            ),
                        });
                    }
                    if !options.tools.iter().any(|known| known == tool) {
                        options.tools.push(tool.to_string());
                    }
                }
            }
            other if other.starts_with('-') => {
                return Err(ParseError {
                    message: tx!("Unknown option \"{other}\" for `blazer run`.", "No conozco la opción «{other}» de `blazer run`."),
                })
            }
            other => prompt.push(other.to_string()),
        }
        index += 1;
    }
    if prompt.is_empty() {
        return Err(ParseError {
            message: tx!("`blazer run` needs a prompt in quotes.", "`blazer run` necesita un prompt entre comillas."),
        });
    }
    if options.output != "text" && options.output != "jsonl" {
        return Err(ParseError {
            message: tx!("unknown output \"{}\": use `text` or `jsonl`.", "salida desconocida «{}»: usa `text` o `jsonl`.",
                options.output
            ),
        });
    }
    options.prompt = prompt.join(" ");
    Ok(Cli::Run(options))
}

fn parse_agents(args: &[&str]) -> Result<Cli, ParseError> {
    let Some(command) = args.first() else {
        return Err(ParseError {
            message: pick("`blazer agents` needs a subcommand: serve, list, show, watch, send, stop, rename.", "`blazer agents` necesita un subcomando: serve, list, show, watch, send, stop, rename.")
                .into(),
        });
    };
    match *command {
        "serve" => Ok(Cli::Agents(AgentsCommand::Serve {
            daemon: args.iter().any(|arg| *arg == "--daemon"),
        })),
        "list" => Ok(Cli::Agents(AgentsCommand::List)),
        "show" => {
            let name = args.get(1).ok_or_else(|| ParseError {
                message: tx!("`blazer agents show` needs a name.", "`blazer agents show` necesita un nombre."),
            })?;
            Ok(Cli::Agents(AgentsCommand::Show {
                name: (*name).to_string(),
            }))
        }
        "watch" => {
            let mut names = Vec::new();
            let mut jsonl = false;
            let mut events = false;
            let mut once = false;
            for arg in &args[1..] {
                match *arg {
                    "--jsonl" => jsonl = true,
                    "--events" => events = true,
                    "--once" => once = true,
                    other if other.starts_with('-') => {
                        return Err(ParseError {
                            message: tx!("Unknown option \"{other}\" for `agents watch`.", "No conozco la opción «{other}» de `agents watch`."),
                        })
                    }
                    name => names.push(name.to_string()),
                }
            }
            Ok(Cli::Agents(AgentsCommand::Watch {
                names,
                jsonl,
                events,
                once,
            }))
        }
        "send" => {
            let mut words: Vec<&str> = Vec::new();
            let mut interrupt = false;
            let mut mode: Option<String> = None;
            let mut rest = args[1..].iter();
            while let Some(arg) = rest.next() {
                match *arg {
                    // The message waits for the agent's next tool boundary; this
                    // is the order that cuts what is running now.
                    "--interrupt" => interrupt = true,
                    "--mode" => {
                        let value = rest.next().ok_or_else(|| ParseError {
                            message: tx!("`--mode` in `agents send` needs a value.", "`--mode` de `agents send` necesita un valor."),
                        })?;
                        mode = Some((*value).to_string());
                    }
                    other if other.starts_with("--mode=") => {
                        mode = Some(other["--mode=".len()..].to_string());
                    }
                    other if other.starts_with('-') => {
                        return Err(ParseError {
                            message: tx!("Unknown option \"{other}\" for `agents send` (there are `--interrupt` and `--mode`).", "No conozco la opción «{other}» de `agents send` (están \
                                 `--interrupt` y `--mode`)."
                            ),
                        })
                    }
                    word => words.push(word),
                }
            }
            if words.len() != 2 {
                return Err(ParseError {
                    message: tx!("`blazer agents send` needs a name and a message.", "`blazer agents send` necesita un nombre y un mensaje."),
                });
            }
            Ok(Cli::Agents(AgentsCommand::Send {
                name: words[0].to_string(),
                message: words[1].to_string(),
                interrupt,
                mode,
            }))
        }
        "stop" => {
            let name = args.get(1).ok_or_else(|| ParseError {
                message: tx!("`blazer agents stop` needs a name.", "`blazer agents stop` necesita un nombre."),
            })?;
            Ok(Cli::Agents(AgentsCommand::Stop {
                name: (*name).to_string(),
            }))
        }
        "rename" => {
            let name = args.get(1).ok_or_else(|| ParseError {
                message: tx!("`blazer agents rename` needs a name.", "`blazer agents rename` necesita un nombre."),
            })?;
            let new_name = args.get(2).ok_or_else(|| ParseError {
                message: tx!("`blazer agents rename` needs the new name.", "`blazer agents rename` necesita el nombre nuevo."),
            })?;
            Ok(Cli::Agents(AgentsCommand::Rename {
                name: (*name).to_string(),
                new_name: (*new_name).to_string(),
            }))
        }
        other => Err(ParseError {
            message: tx!("Unknown `blazer agents` subcommand: \"{other}\".", "Subcomando de `blazer agents` desconocido: «{other}»."),
        }),
    }
}

/// `blazer chatgpt push-login [<servidor>] [--lang es|en]`.
fn parse_chatgpt(args: &[&str]) -> Result<Cli, ParseError> {
    let Some(order) = args.first() else {
        return Err(ParseError {
            message: tx!("`blazer chatgpt` needs an order: `push-login <server>`.", "`blazer chatgpt` necesita una orden: `push-login <servidor>`."),
        });
    };
    match *order {
        "push-login" => {
            let mut server = None;
            let mut lang = None;
            let mut index = 1;
            while index < args.len() {
                match args[index] {
                    "--lang" => {
                        let value = take_value(args, &mut index, "--lang")?;
                        lang = Some(value.to_string());
                    }
                    flag if flag.starts_with('-') => {
                        return Err(ParseError {
                            message: tx!("Unknown option \"{flag}\" for `blazer chatgpt`.", "No conozco la opción «{flag}» de `blazer chatgpt`."),
                        })
                    }
                    value => {
                        if server.is_some() {
                            return Err(ParseError {
                                message: pick("`blazer chatgpt push-login` takes one server only.", "`blazer chatgpt push-login` toma un solo servidor.")
                                    .into(),
                            });
                        }
                        server = Some(value.to_string());
                    }
                }
                index += 1;
            }
            Ok(Cli::Chatgpt(ChatgptCommand::PushLogin { server, lang }))
        }
        other => Err(ParseError {
            message: tx!("Unknown `blazer chatgpt` order \"{other}\"; the only one is `push-login`.", "No conozco la orden «{other}» de `blazer chatgpt`; la única es `push-login`."
            ),
        }),
    }
}

fn parse_connector(args: &[&str]) -> Result<Cli, ParseError> {
    let Some(command) = args.first() else {
        return Err(ParseError {
            message: tx!("`blazer connector` needs a subcommand: check.", "`blazer connector` necesita un subcomando: check."),
        });
    };
    match *command {
        "check" => {
            let mut target: Vec<String> = Vec::new();
            let mut lang = None;
            let mut index = 1;
            while index < args.len() {
                match args[index] {
                    "--lang" => {
                        let value = take_value(args, &mut index, "--lang")?;
                        if !matches!(value, "es" | "en") {
                            return Err(ParseError {
                                message: tx!("unknown language \"{value}\": use `es` or `en`.", "idioma desconocido «{value}»: usa `es` o `en`."),
                            });
                        }
                        lang = Some(value.to_string());
                    }
                    other if other.starts_with('-') && !other.contains(char::is_whitespace) => {
                        return Err(ParseError {
                            message: tx!("Unknown option \"{other}\" for `blazer connector check`.", "No conozco la opción «{other}» de `blazer connector check`."
                            ),
                        });
                    }
                    // The command of a local connector carries its own flags
                    // (`python3 hello.py --http 8080`), so anything after the
                    // first word is the command, not ours.
                    word => target.push(word.to_string()),
                }
                index += 1;
            }
            if target.is_empty() {
                return Err(ParseError {
                    message: pick("`blazer connector check` needs a URL or a command. Example: blazer connector check \"python3 hello.py\"", "`blazer connector check` necesita una URL o un comando. Ejemplo: \
                              blazer connector check \"python3 hello.py\"")
                        .into(),
                });
            }
            Ok(Cli::Connector(ConnectorCommand::Check {
                target: target.join(" "),
                lang,
            }))
        }
        other => Err(ParseError {
            message: tx!("Unknown `blazer connector` subcommand: \"{other}\".", "Subcomando de `blazer connector` desconocido: «{other}»."),
        }),
    }
}

fn parse_reply(args: &[&str]) -> Result<Cli, ParseError> {
    let name = args.first().ok_or_else(|| ParseError {
        message: tx!("`blazer reply` needs the name of the agent and the id.", "`blazer reply` necesita el nombre del agente y el id."),
    })?;
    let id = args.get(1).ok_or_else(|| ParseError {
        message: tx!("`blazer reply` needs the id of the request.", "`blazer reply` necesita el id de la petición."),
    })?;
    let mut decision = None;
    let mut reason = None;
    let mut answer = None;
    let mut index = 2;
    while index < args.len() {
        match args[index] {
            "--allow" => decision = Some("allow".to_string()),
            "--deny" => {
                decision = Some("deny".to_string());
                // An optional reason follows `--deny` unless the next token is
                // another flag or another command's value.
                if let Some(next) = args.get(index + 1) {
                    if !next.starts_with('-') {
                        reason = Some((*next).to_string());
                        index += 1;
                    }
                }
            }
            "--answer" => {
                decision = Some("answer".to_string());
                answer = Some(take_value(args, &mut index, "--answer")?.to_string());
            }
            "--reason" => reason = Some(take_value(args, &mut index, "--reason")?.to_string()),
            other => {
                return Err(ParseError {
                    message: tx!("Unknown option \"{other}\" for `blazer reply`.", "No conozco la opción «{other}» de `blazer reply`."),
                })
            }
        }
        index += 1;
    }
    let decision = decision.ok_or_else(|| ParseError {
        message: tx!("`blazer reply` needs `--allow`, `--deny` or `--answer`.", "`blazer reply` necesita `--allow`, `--deny` o `--answer`."),
    })?;
    if decision == "answer" && answer.is_none() {
        return Err(ParseError {
            message: tx!("`--answer` needs a text.", "`--answer` necesita un texto."),
        });
    }
    Ok(Cli::Reply(ReplyOptions {
        name: (*name).to_string(),
        id: (*id).to_string(),
        decision,
        reason,
        answer,
    }))
}

// =============================================================================
// Styling
// =============================================================================

/// Whether to emit colour.
///
/// Two ways to say no, both of them standard: `NO_COLOR` set to anything (the
/// convention at no-color.org, which every well-behaved CLI honours), and a
/// stdout that is not a terminal — because `blazer help > ayuda.txt` should
/// produce a readable file, not escape sequences.
fn use_colour() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    std::io::IsTerminal::is_terminal(&std::io::stdout())
}

/// Colour for text that is printed, not rendered.
///
/// Shared with `update` and `doctor` so everything the binary says outside the
/// interface is dressed the same and obeys `NO_COLOR` in one place.
pub(crate) struct Paint {
    colour: bool,
}

impl Paint {
    pub(crate) fn new() -> Self {
        Self {
            colour: use_colour(),
        }
    }

    pub(crate) fn wrap(&self, code: &str, text: &str) -> String {
        if self.colour {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }

    /// The logo and headings: the same blue the interface uses for its frames.
    pub(crate) fn brand(&self, text: &str) -> String {
        self.wrap("1;38;5;33", text)
    }

    pub(crate) fn bold(&self, text: &str) -> String {
        self.wrap("1", text)
    }

    pub(crate) fn dim(&self, text: &str) -> String {
        self.wrap("2", text)
    }

    pub(crate) fn good(&self, text: &str) -> String {
        self.wrap("32", text)
    }

    pub(crate) fn warn(&self, text: &str) -> String {
        self.wrap("33", text)
    }
}

/// The logo, in the colour the interface paints it.
///
/// Shared with the splash screen rather than copied, so the thing people see
/// when they type `blazer help` is the thing they see when it starts. A second
/// copy would drift the first time either changed.
pub(crate) fn banner(paint: &Paint) -> String {
    let mut out = String::new();
    out.push('\n');
    for line in BLAZER_LOGO {
        let _ = writeln!(out, "{}", paint.brand(line));
    }
    out
}

/// `blazer version`.
///
/// The first line is `blazer <version>` and nothing else, so it can be read by
/// a script without parsing prose. The rest is what a bug report needs and
/// nobody remembers to ask for.
pub fn version_text() -> String {
    let paint = Paint::new();
    let mut out = String::new();
    let _ = writeln!(out, "{} {}", paint.bold("blazer"), version_number());
    if let Some(hash) = commit_hash(option_env!("BLAZER_GIT_SHA")) {
        let _ = writeln!(out, "{}    {}", paint.dim("commit"), hash);
    }
    let _ = writeln!(
        out,
        "{}  {} {}",
        paint.dim(pick("platform  ", "plataforma")),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    // No logo here, unlike every other command: the version is read by
    // scripts and by people pasting it into a bug report, and a banner after
    // it (where it used to land) only buried the one line they came for.
    out
}

/// The version this binary was built as.
pub fn version_number() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// `0.1.0 (a3793464)` — the release number, and the commit behind it.
///
/// The version leads because that is what rises publicly, tag by tag; the
/// commit is the debug detail that takes you straight to the code, and nothing
/// more goes in. Pure so the shape is tested; `build.rs` supplies the hash.
/// Test-only: `version_text` builds the same line itself, one field per line.
#[cfg(test)]
fn format_build_id(version: &str, hash: Option<&str>) -> String {
    match commit_hash(hash) {
        Some(hash) => format!("{version} ({hash})"),
        None => version.to_string(),
    }
}

/// The commit this build came from, or `None` when there was no git to ask.
fn commit_hash(hash: Option<&str>) -> Option<&str> {
    hash.map(str::trim).filter(|value| !value.is_empty())
}

/// `blazer help`.
pub fn help_text() -> String {
    let paint = Paint::new();
    let mut out = banner(&paint);

    let _ = writeln!(
        out,
        "  {}  {}\n",
        pick("A coding agent that lives in your terminal.", "Un agente de programación que vive en tu terminal."),
        paint.dim(&format!("v{}", version_number()))
    );

    let _ = writeln!(out, "{}", paint.bold(pick("USAGE", "USO")));
    let _ = writeln!(
        out,
        "  blazer                       {}",
        paint.dim(pick("opens the interface", "abre la interfaz"))
    );
    let _ = writeln!(out, "{}", pick("  blazer <command> [options]\n", "  blazer <comando> [opciones]\n"));

    let _ = writeln!(out, "{}", paint.bold(pick("COMMANDS", "COMANDOS")));
    for (name, description) in [
        (
            "run",
            pick("One agent without a screen. It returns its final answer.", "Un agente sin pantalla. Devuelve su respuesta final."),
        ),
        (
            "agents",
            pick("List, follow, write to or stop the agents without a screen.", "Lista, mira, espera, escribe o para los agentes sin pantalla."),
        ),
        (
            "reply",
            pick("Answers a permission or a question from an agent.", "Contesta un permiso o una pregunta de un agente."),
        ),
        ("attach", pick("Opens the interface on an agent without a screen.", "Abre la interfaz sobre un agente sin pantalla.")),
        ("mcp", pick("Speaks MCP over stdio with the agent tools.", "Habla MCP por stdio con las siete herramientas de agentes.")),
        (
            "connector",
            pick("Checks a connector: handshake, card, annotations and schemas.", "Comprueba un conector: saludo, ficha, anotaciones y esquemas."),
        ),
        (
            "version",
            pick("The installed version, the commit and the platform.", "La versión instalada, el commit y la plataforma."),
        ),
        ("help", pick("This.", "Esto.")),
        (
            "update",
            pick("Looks for a new version and installs it. --check only looks.", "Busca una versión nueva y la instala. --check solo mira."),
        ),
        (
            "doctor",
            pick("Checks the installation, the configuration and the credentials.", "Revisa instalación, configuración y credenciales."),
        ),
        (
            "report",
            pick("Prepares a file to report a failure, with no private data.", "Prepara un fichero para avisar de un fallo, sin datos privados."),
        ),
    ] {
        let _ = writeln!(out, "  {:<12} {}", paint.brand(name), description);
    }
    out.push('\n');

    let _ = writeln!(out, "{}", paint.bold(pick("AGENTS WITHOUT A SCREEN", "AGENTES SIN PANTALLA")));
    for (flag, description) in [
        (
            "run \"<prompt>\"",
            "--cwd, --model, --mode, --profile, --name, --max-cost, --output text|jsonl",
        ),
        ("agents list|show|watch", pick("watch takes --jsonl, --events and --once.", "watch admite --jsonl, --events y --once.")),
        ("agents send|stop", pick("Write to an agent or stop it.", "Escribe a un agente o páralo.")),
        ("agents rename", pick("Give an agent another name.", "Dale otro nombre a un agente.")),
        (pick("reply <name> <id>", "reply <nombre> <id>"), pick("--allow | --deny [reason] | --answer \"…\"", "--allow | --deny [motivo] | --answer \"…\"")),
    ] {
        let _ = writeln!(out, "  {:<22} {}", paint.brand(flag), description);
    }
    out.push('\n');

    let _ = writeln!(out, "{}", paint.bold(pick("INTERFACE OPTIONS", "OPCIONES DE LA INTERFAZ")));
    for (flag, description) in [
        ("--resume <id>", pick("Reopens a saved session.", "Reabre una sesión guardada.")),
        ("--lang <es|en>", pick("Sets the language.", "Fuerza el idioma.")),
        ("--demo", pick("Demo mode.", "Modo demostración.")),
        (
            "--browser",
            pick("The sessions of this start open with the agent's browser.", "Las sesiones de esta arranque abren con el navegador del agente."),
        ),
        (
            "--computer-use",
            pick("The sessions of this start open with the mouse and the screen.", "Las sesiones de esta arranque abren con el ratón y la pantalla."),
        ),
    ] {
        let _ = writeln!(out, "  {:<16} {}", paint.brand(flag), description);
    }
    out.push('\n');

    let _ = writeln!(
        out,
        "  {}",
        paint.dim(pick("Inside the interface, /help lists the shortcuts and the tools.", "Dentro de la interfaz, /help lista los atajos y las herramientas."))
    );
    out
}

/// `blazer <comando> --help`: the page for that command.
///
/// A page of its own, in the language the rest of the command line speaks: what the command is for, how it is written
/// and every option it takes. A topic nobody knows falls back to the general
/// help rather than to an error — the person asking for help should never be
/// told they got that wrong.
pub fn command_help(topic: &str) -> String {
    let paint = Paint::new();
    let page = if spanish() {
        spanish_page(topic)
    } else {
        english_page(topic)
    };
    let Some((usage, about, entries)) = page else {
        return help_text();
    };
    let list_title = if matches!(topic, "agents" | "connector" | "chatgpt") {
        pick("SUBCOMMANDS", "SUBCOMANDOS")
    } else {
        pick("OPTIONS", "OPCIONES")
    };

    let mut out = banner(&paint);
    let _ = writeln!(out, "  {}\n", about);
    let _ = writeln!(out, "{}", paint.bold(pick("USAGE", "USO")));
    let _ = writeln!(out, "  {}\n", paint.brand(usage));
    let _ = writeln!(out, "{}", paint.bold(list_title));
    for (name, description) in entries {
        let _ = writeln!(out, "  {:<26} {}", paint.brand(name), description);
    }
    out.push('\n');
    let _ = writeln!(
        out,
        "  {}",
        paint.dim(pick("Everything else blazer takes: \"blazer help\".", "Todo lo demás que acepta blazer, en «blazer help»."))
    );
    out
}

/// How a page is written, what the command is for, and what it takes.
type Page = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// The pages in English. The same commands and options as [`spanish_page`], in
/// the same order: a test holds the two together.
fn english_page(topic: &str) -> Option<Page> {
    Some(match topic {
        "run" => (
            "blazer run \"<prompt>\" [options]",
            "One agent without a screen, on that prompt. It returns its final answer.",
            &[
                ("--cwd <path>", "Where the agent works."),
                ("--model <name>", "The model it uses."),
                ("--provider <id>", "The provider of that model."),
                ("--mode <mode>", "auto, plan, accept-edits, yolo…"),
                ("--profile <name>", "A configured agent profile."),
                ("--connection direct|server", "How it reaches the model: directly or through the server."),
                ("--name <name>", "The name to control it by afterwards."),
                ("--max-cost <money>", "Stops it when it has spent that much."),
                ("--max-steps <n>", "Maximum number of steps."),
                ("--output text|jsonl", "How it reports what it does."),
                ("--wait-replies", "Waits for you to answer its permissions."),
                ("--no-coauthor", "Its commits do not name Blazer as co-author."),
                ("--browser", "Turns on the agent's browser, as `/tools browser` does in the TUI."),
                ("--computer-use", "Turns on the mouse and the screen, as `/tools computer-use` does in the TUI."),
                ("--tools script|browser|computer-use", "Turns them on for this agent, as `/tools` does in the TUI."),
                ("--worktree <name>", "A git worktree of its own, outside the repository, on its own branch from the current HEAD. Off by default; it is not deleted at the end."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents" => (
            "blazer agents <subcommand>",
            "The agents without a screen on this computer.",
            &[
                ("serve [--daemon]", "The host that runs them in the background."),
                ("list", "Which ones there are and how they are."),
                ("show <name>", "Everything known about one."),
                ("watch [names…]", "Follows the agents and tells what happens to them."),
                ("send <name> \"<message>\"", "Write to it as its person."),
                ("stop <name>", "Stop it."),
                ("rename <name> <new>", "Give it another name; the session stays where it is."),
            ],
        ),
        "agents serve" => (
            "blazer agents serve [--daemon]",
            "The host that runs the agents without a screen.",
            &[
                ("--daemon", "Stays in the background."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents list" => (
            "blazer agents list",
            "The agents on this computer and their state.",
            &[
                ("-h, --help", "This help."),
            ],
        ),
        "agents show" => (
            "blazer agents show <name>",
            "Everything known about an agent: state, task and last answer.",
            &[
                ("<name>", "The name it was started with."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents watch" => (
            "blazer agents watch [names…] [options]",
            "Follows the agents: it opens with the header and the last steps of each one, and goes on live.",
            &[
                ("<names…>", "Who to follow. Without names, all of them."),
                ("--jsonl", "One JSON line per event, for a program to read."),
                ("--events", "With --jsonl, tells every step too, not only the stops."),
                ("--once", "Ends at the first stop. For waiting in the background."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents send" => (
            "blazer agents send <name> \"<message>\" [options]",
            "Write to an agent as its person: it reads the message between two tools, and --interrupt cuts what it is doing.",
            &[
                ("<name>", "The name it was started with."),
                ("<message>", "What you tell it, in quotes."),
                ("--interrupt", "Cuts the call or the command in flight and goes on with the message."),
                ("--mode <mode>", "The permission mode from now on: ask, edit, auto, yolo, plan."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents stop" => (
            "blazer agents stop <name>",
            "Stops an agent.",
            &[
                ("<name>", "The name it was started with."),
                ("-h, --help", "This help."),
            ],
        ),
        "agents rename" => (
            "blazer agents rename <name> <new>",
            "Gives an agent another name. The session and its history stay where they are.",
            &[
                ("<name>", "The name it has now."),
                ("<new>", "The new name: lowercase letters, digits and hyphens; it cannot be taken."),
                ("-h, --help", "This help."),
            ],
        ),
        "reply" => (
            "blazer reply <name> <id> --allow|--deny|--answer",
            "Answers a permission or a question from an agent.",
            &[
                ("--allow", "Allows it."),
                ("--deny [reason]", "Denies it, and says why."),
                ("--answer \"<text>\"", "Answers its question."),
                ("--reason \"<text>\"", "The reason, when it does not follow --deny."),
                ("-h, --help", "This help."),
            ],
        ),
        "attach" => (
            "blazer attach <name>",
            "Opens the interface on an agent that runs without a screen.",
            &[
                ("<name>", "The name it was started with."),
                ("-h, --help", "This help."),
            ],
        ),
        "mcp" => (
            "blazer mcp",
            "Speaks MCP over stdio with the agent tools.",
            &[
                ("-h, --help", "This help."),
            ],
        ),
        "connector" => (
            "blazer connector <subcommand>",
            "Checks a connector made for Blazer.",
            &[
                ("check <url|command>", "Connects and says plainly what is wrong: handshake, card, annotations, schemas and times."),
            ],
        ),
        "connector check" => (
            "blazer connector check <url|command> [--lang es|en]",
            "Connects to a connector and says plainly what is wrong. Exits with 0 if it is fine and with 1 if there is something to fix.",
            &[
                ("<url|command>", "The URL (http://…/mcp) of a remote connector, or the command of a local one in quotes."),
                ("--lang es|en", "The language of the report. By default, the one of the terminal."),
                ("-h, --help", "This help."),
            ],
        ),
        "chatgpt" => (
            "blazer chatgpt <subcommand>",
            "The ChatGPT subscription when you signed in on another machine.",
            &[
                ("push-login [<server>]", "Copies to that server the official-path credential already linked here, over the usual authenticated channel. The server uses its own machine identifier."),
            ],
        ),
        "chatgpt push-login" => (
            "blazer chatgpt push-login [<server>] [--lang es|en]",
            "Copies the official-path credential of this laptop to the server. It is needed because the answer of the sign-in can only reach 127.0.0.1 on the machine with the browser.",
            &[
                ("<server>", "The address of the server. If left out, the one in client.toml."),
                ("--lang es|en", "The language of the report. By default, the one of the terminal."),
                ("-h, --help", "This help."),
            ],
        ),
        "update" | "upgrade" => (
            "blazer update [--check]",
            "Looks for a new version and installs it.",
            &[
                ("--check", "Only looks; installs nothing."),
                ("-h, --help", "This help."),
            ],
        ),
        "doctor" => (
            "blazer doctor",
            "Checks the installation, the configuration and the credentials.",
            &[
                ("-h, --help", "This help."),
            ],
        ),
        "report" => (
            "blazer report",
            "Computer, version and counted failures, with no keys, paths or conversations. It sends nothing.",
            &[
                ("-h, --help", "This help."),
            ],
        ),
        "version" => (
            "blazer version",
            "The installed version, the commit and the platform.",
            &[
                ("-h, --help", "This help."),
            ],
        ),
        _ => return None,
    })
}

fn spanish_page(topic: &str) -> Option<Page> {
    Some(match topic {
        "run" => (
            "blazer run \"<prompt>\" [opciones]",
            "Un agente sin pantalla sobre ese prompt. Devuelve su respuesta final.",
            &[
                ("--cwd <ruta>", "Dónde trabaja el agente."),
                ("--model <nombre>", "El modelo que usa."),
                ("--provider <id>", "El proveedor de ese modelo."),
                ("--mode <modo>", "auto, plan, accept-edits, yolo…"),
                ("--profile <nombre>", "Un perfil de agente configurado."),
                (
                    "--connection direct|server",
                    "Por dónde habla con el modelo: directamente o a través del servidor.",
                ),
                ("--name <nombre>", "Nombre con el que se le controla después."),
                ("--max-cost <dinero>", "Lo para al llegar a ese gasto."),
                ("--max-steps <n>", "Número máximo de pasos."),
                ("--output text|jsonl", "Cómo informa de lo que hace."),
                ("--wait-replies", "Espera a que le contestes los permisos."),
                (
                    "--no-coauthor",
                    "Sus commits no llevan la firma de Blazer como coautor.",
                ),
                (
                    "--browser",
                    "Enciende el navegador del agente para este agente, como `/tools browser` en la TUI.",
                ),
                (
                    "--computer-use",
                    "Enciende el ratón y la pantalla, como `/tools computer-use` en la TUI.",
                ),
                (
                    "--tools script|browser|computer-use",
                    "Las enciende para este agente, como `/tools` en la TUI.",
                ),
                (
                    "--worktree <nombre>",
                    "Un worktree git propio, fuera del repositorio, con rama propia desde el HEAD actual. Apagado por defecto; no se borra al terminar.",
                ),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents" => (
            "blazer agents <subcomando>",
            "Los agentes sin pantalla de este ordenador.",
            &[
                (
                    "serve [--daemon]",
                    "El anfitrión que los ejecuta en segundo plano.",
                ),
                ("list", "Cuáles hay y en qué estado."),
                ("show <nombre>", "Todo lo que se sabe de uno."),
                ("watch [nombres…]", "Sigue a los agentes y cuenta lo que les pasa."),
                ("send <nombre> \"<mensaje>\"", "Escríbele como si fueras su persona."),
                ("stop <nombre>", "Páralo."),
                ("rename <nombre> <nuevo>", "Dale otro nombre; la sesión no se mueve."),
            ],
        ),
        "agents serve" => (
            "blazer agents serve [--daemon]",
            "El anfitrión que ejecuta los agentes sin pantalla.",
            &[
                ("--daemon", "Se queda en segundo plano."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents list" => (
            "blazer agents list",
            "Los agentes de este ordenador y su estado.",
            &[("-h, --help", "Esta ayuda.")],
        ),
        "agents show" => (
            "blazer agents show <nombre>",
            "Todo lo que se sabe de un agente: estado, tarea y última respuesta.",
            &[
                ("<nombre>", "El nombre con el que se lanzó."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents watch" => (
            "blazer agents watch [nombres…] [opciones]",
            "Sigue a los agentes: abre con la cabecera y los últimos pasos de cada uno, y sigue en vivo.",
            &[
                (
                    "<nombres…>",
                    "A quién sigue. Sin nombres, a todos.",
                ),
                ("--jsonl", "Una línea JSON por evento, para leerlo con un programa."),
                (
                    "--events",
                    "Con --jsonl, cuenta también cada paso, no solo las paradas.",
                ),
                ("--once", "Termina en la primera parada. Para esperar en segundo plano."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents send" => (
            "blazer agents send <nombre> \"<mensaje>\" [opciones]",
            "Escribe a un agente como si fueras su persona: lo lee entre dos herramientas, y con \
             --interrupt cortas lo que está haciendo.",
            &[
                ("<nombre>", "El nombre con el que se lanzó."),
                ("<mensaje>", "Lo que le dices, entre comillas."),
                (
                    "--interrupt",
                    "Corta la llamada o el comando en curso y sigue con el mensaje.",
                ),
                (
                    "--mode <modo>",
                    "El modo de permisos desde ahora: ask, edit, auto, yolo, plan.",
                ),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents stop" => (
            "blazer agents stop <nombre>",
            "Para un agente.",
            &[
                ("<nombre>", "El nombre con el que se lanzó."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "agents rename" => (
            "blazer agents rename <nombre> <nuevo>",
            "Le da otro nombre a un agente. La sesión y su historia no se mueven.",
            &[
                ("<nombre>", "El nombre que tiene ahora."),
                (
                    "<nuevo>",
                    "El nombre nuevo: minúsculas, dígitos y guiones; no puede estar cogido.",
                ),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "reply" => (
            "blazer reply <nombre> <id> --allow|--deny|--answer",
            "Contesta un permiso o una pregunta de un agente.",
            &[
                ("--allow", "Lo permite."),
                ("--deny [motivo]", "Lo niega, y le dice por qué."),
                ("--answer \"<texto>\"", "Contesta su pregunta."),
                ("--reason \"<texto>\"", "El motivo, cuando no va detrás de --deny."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "attach" => (
            "blazer attach <nombre>",
            "Abre la interfaz sobre un agente que corre sin pantalla.",
            &[
                ("<nombre>", "El nombre con el que se lanzó."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "mcp" => (
            "blazer mcp",
            "Habla MCP por stdio con las herramientas de agentes.",
            &[("-h, --help", "Esta ayuda.")],
        ),
        "connector" => (
            "blazer connector <subcomando>",
            "Comprueba un conector hecho para Blazer.",
            &[(
                "check <url|comando>",
                "Se conecta y dice en llano qué falla: saludo, ficha, anotaciones, esquemas y tiempos.",
            )],
        ),
        "connector check" => (
            "blazer connector check <url|comando> [--lang es|en]",
            "Se conecta a un conector y dice en llano qué falla. Sale con 0 si está bien y con 1 si hay algo que arreglar.",
            &[
                (
                    "<url|comando>",
                    "Una URL (http://…/mcp) de un conector remoto, o el comando de uno local entre comillas.",
                ),
                ("--lang es|en", "El idioma del informe. Por defecto, el de la terminal."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "chatgpt" => (
            "blazer chatgpt <subcomando>",
            "La suscripción de ChatGPT cuando el inicio de sesión ocurrió en otra máquina.",
            &[(
                "push-login [<servidor>]",
                "Copia a ese servidor la credencial de la vía oficial que ya está vinculada aquí, por el canal autenticado de siempre. El servidor pone su propio identificador de máquina.",
            )],
        ),
        "chatgpt push-login" => (
            "blazer chatgpt push-login [<servidor>] [--lang es|en]",
            "Copia la credencial de la vía oficial de este portátil al servidor. Hace falta porque la vuelta del inicio de sesión solo puede llegar a 127.0.0.1 en la máquina que tiene el navegador.",
            &[
                (
                    "<servidor>",
                    "La dirección del servidor. Si se omite, la de client.toml.",
                ),
                ("--lang es|en", "El idioma del informe. Por defecto, el de la terminal."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "update" | "upgrade" => (
            "blazer update [--check]",
            "Busca una versión nueva y la instala.",
            &[
                ("--check", "Solo mira si hay una nueva; no instala nada."),
                ("-h, --help", "Esta ayuda."),
            ],
        ),
        "doctor" => (
            "blazer doctor",
            "Revisa instalación, configuración y credenciales.",
            &[("-h, --help", "Esta ayuda.")],
        ),
        "report" => (
            "blazer report",
            "Equipo, versión y fallos contados, sin claves, rutas ni conversaciones. No envía nada.",
            &[("-h, --help", "Esta ayuda.")],
        ),
        "version" => (
            "blazer version",
            "La versión instalada, el commit y la plataforma.",
            &[("-h, --help", "Esta ayuda.")],
        ),
        _ => return None,
    })
}

/// What to print when the command line did not make sense.
pub fn error_text(error: &ParseError) -> String {
    let paint = Paint {
        colour: std::env::var_os("NO_COLOR").is_none()
            && std::io::IsTerminal::is_terminal(&std::io::stderr()),
    };
    format!(
        "{}{} {}\n  {}\n",
        banner(&paint),
        paint.wrap("1;31", "error:"),
        error.message,
        paint.dim(pick("Try \"blazer help\" to see what it takes.", "Prueba «blazer help» para ver lo que acepta."))
    )
}

pub(crate) fn exit_text(session_id: Option<&str>) -> String {
    let paint = Paint::new();
    let mut out = banner(&paint);
    if let Some(session_id) = session_id {
        let _ = writeln!(out, "\n{}", paint.bold("Resume this session with:"));
        let _ = writeln!(out, "  blazer --resume {session_id}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_arguments_opens_the_interface() {
        assert_eq!(
            parse::<&str>(&[]),
            Ok(Cli::Tui {
                browser: false,
                computer_use: false
            })
        );
    }

    #[test]
    fn subcommands_win_from_the_first_position() {
        assert_eq!(parse(&["version"]), Ok(Cli::Version));
        assert_eq!(parse(&["help"]), Ok(Cli::Help));
        assert_eq!(parse(&["doctor"]), Ok(Cli::Doctor));
        assert_eq!(parse(&["update"]), Ok(Cli::Update { check_only: false }));
        assert_eq!(
            parse(&["upgrade"]),
            Ok(Cli::Update { check_only: false }),
            "both spellings, because people type both"
        );
    }

    #[test]
    fn update_can_be_asked_to_only_look() {
        assert_eq!(
            parse(&["update", "--check"]),
            Ok(Cli::Update { check_only: true })
        );
    }

    #[test]
    fn run_can_be_asked_not_to_sign_its_commits() {
        match parse(&["run", "arregla", "--no-coauthor"]) {
            Ok(Cli::Run(options)) => {
                assert!(options.no_coauthor);
                assert!(
                    command_help("run").contains("--no-coauthor"),
                    "the option must be in `blazer help run`"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Encargo 272: `--worktree <nombre>` asks for a worktree of the agent's
    /// own; without it, nothing changes.
    #[test]
    fn run_can_ask_for_a_worktree_of_its_own() {
        match parse(&["run", "arregla", "--worktree", "fix-auth"]) {
            Ok(Cli::Run(options)) => {
                assert_eq!(options.worktree.as_deref(), Some("fix-auth"));
                assert!(
                    command_help("run").contains("--worktree"),
                    "the option must be in `blazer help run`"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["run", "arregla"]) {
            Ok(Cli::Run(options)) => assert_eq!(options.worktree, None),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// `--tools script` opens code mode for that one agent, as `/tools script`
    /// does in the TUI; a tool nobody can open that way is refused here.
    #[test]
    fn run_can_open_code_mode_and_refuses_other_tools() {
        match parse(&["run", "arregla", "--tools", "script"]) {
            Ok(Cli::Run(options)) => assert_eq!(options.tools, vec!["script".to_string()]),
            other => panic!("unexpected {other:?}"),
        }
        let error = parse(&["run", "arregla", "--tools", "navegador"]).expect_err("refused");
        assert!(error.message.contains("«navegador»"), "{:?}", error);
        assert!(command_help("run").contains("--tools script"));
    }

    /// Lote 222, punto 7: `--browser` and `--computer-use` return, and they
    /// open that door for the sessions this process starts — the TUI's and a
    /// headless `run`'s, as `/tools` does inside.
    #[test]
    fn the_tui_flags_open_the_doors_of_the_sessions_it_starts() {
        match parse(&["--browser"]) {
            Ok(Cli::Tui {
                browser,
                computer_use,
            }) => {
                assert!(browser, "the flag says so");
                assert!(!computer_use, "the other door stays shut");
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["--computer-use"]) {
            Ok(Cli::Tui {
                browser,
                computer_use,
            }) => {
                assert!(computer_use);
                assert!(!browser);
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["--browser", "--computer-use", "--lang", "en"]) {
            Ok(Cli::Tui {
                browser,
                computer_use,
            }) => {
                assert!(browser && computer_use, "both doors, other flags intact");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(help_text().contains("--browser"), "the help lists the flag");
        assert!(
            help_text().contains("--computer-use"),
            "the help lists the other flag"
        );
    }

    /// `blazer run` gets the same two doors, as flags and by name in `--tools`.
    #[test]
    fn run_takes_the_two_doors_too() {
        match parse(&["run", "arregla", "--browser"]) {
            Ok(Cli::Run(options)) => {
                assert_eq!(options.tools, vec!["browser".to_string()])
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["run", "arregla", "--computer-use"]) {
            Ok(Cli::Run(options)) => {
                assert_eq!(options.tools, vec!["computer-use".to_string()])
            }
            other => panic!("unexpected {other:?}"),
        }
        match parse(&["run", "arregla", "--tools", "browser,computer-use"]) {
            Ok(Cli::Run(options)) => {
                assert_eq!(
                    options.tools,
                    vec!["browser".to_string(), "computer-use".to_string()]
                )
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// `--connection` says where the model call goes, and a value nobody knows
    /// is refused here, before anything is launched.
    #[test]
    fn run_takes_the_connection_and_refuses_anything_else() {
        match parse(&["run", "arregla", "--connection", "server"]) {
            Ok(Cli::Run(options)) => assert_eq!(options.connection.as_deref(), Some("server")),
            other => panic!("unexpected {other:?}"),
        }
        let error = parse(&["run", "arregla", "--connection", "remoto"]).expect_err("refused");
        assert!(error.message.contains("«remoto»"), "{:?}", error);
        assert!(error.message.contains("direct") && error.message.contains("server"));
        assert!(command_help("run").contains("--connection"));
    }

    #[test]
    fn run_parses_the_prompt_and_the_flags_the_design_names() {
        assert_eq!(
            parse(&[
                "run",
                "arregla el test",
                "--cwd",
                "/tmp/x",
                "--model",
                "mimo",
                "--mode",
                "auto",
                "--profile",
                "barato",
                "--name",
                "sonda",
                "--max-cost",
                "0.20",
                "--max-steps",
                "40",
                "--output",
                "jsonl",
            ]),
            Ok(Cli::Run(RunOptions {
                prompt: "arregla el test".into(),
                cwd: Some("/tmp/x".into()),
                model: Some("mimo".into()),
                provider: None,
                mode: Some("auto".into()),
                profile: Some("barato".into()),
                connection: None,
                name: Some("sonda".into()),
                max_cost: Some("0.20".into()),
                max_steps: Some("40".into()),
                output: "jsonl".into(),
                wait_replies: false,
                no_coauthor: false,
                tools: Vec::new(),
                worktree: None,
            }))
        );
    }

    #[test]
    fn agents_watch_accepts_names_and_jsonl_and_events() {
        assert_eq!(
            parse(&["agents", "watch", "a", "b", "--jsonl", "--events"]),
            Ok(Cli::Agents(AgentsCommand::Watch {
                names: vec!["a".into(), "b".into()],
                jsonl: true,
                events: true,
                once: false,
            }))
        );
    }

    /// `watch | head -1` never woke anyone: the pipe ends only when the watch
    /// dies. `--once` ends the watch itself at the first stop.
    /// `blazer agents rename <nombre> <nuevo>`: the same rename the MCP
    /// offers, for a person at a terminal.
    #[test]
    fn agents_rename_takes_the_old_name_and_the_new_one() {
        assert_eq!(
            parse(&["agents", "rename", "vega", "rigel"]),
            Ok(Cli::Agents(AgentsCommand::Rename {
                name: "vega".into(),
                new_name: "rigel".into(),
            }))
        );
        assert_eq!(
            parse(&["agents", "rename", "vega"]),
            Err(ParseError {
                message: "`blazer agents rename` necesita el nombre nuevo.".into(),
            })
        );
        assert_eq!(
            parse(&["agents", "rename"]),
            Err(ParseError {
                message: "`blazer agents rename` necesita un nombre.".into(),
            })
        );
    }

    #[test]
    fn agents_watch_once_ends_at_the_first_stop() {
        assert_eq!(
            parse(&["agents", "watch", "a", "--once", "--jsonl"]),
            Ok(Cli::Agents(AgentsCommand::Watch {
                names: vec!["a".into()],
                jsonl: true,
                events: false,
                once: true,
            }))
        );
    }

    #[test]
    fn reply_needs_one_decision_and_a_deny_takes_its_reason() {
        assert_eq!(
            parse(&["reply", "agente-1", "p1", "--deny", "toca la red"]),
            Ok(Cli::Reply(ReplyOptions {
                name: "agente-1".into(),
                id: "p1".into(),
                decision: "deny".into(),
                reason: Some("toca la red".into()),
                answer: None,
            }))
        );
        assert!(parse(&["reply", "agente-1", "p1"]).is_err());
    }

    #[test]
    fn the_flag_spellings_work_too() {
        assert_eq!(parse(&["--version"]), Ok(Cli::Version));
        assert_eq!(parse(&["-V"]), Ok(Cli::Version));
        assert_eq!(parse(&["--help"]), Ok(Cli::Help));
        assert_eq!(parse(&["-h"]), Ok(Cli::Help));
        assert_eq!(parse(&["--update"]), Ok(Cli::Update { check_only: false }));
    }

    #[test]
    fn help_is_found_wherever_it_was_typed() {
        // People append --help to a command they already wrote as often as
        // they lead with it.
        assert_eq!(parse(&["--demo", "--help"]), Ok(Cli::Help));
    }

    #[test]
    fn the_flags_the_interface_takes_still_open_the_interface() {
        let closed = |browser, computer_use| Ok(Cli::Tui {
            browser,
            computer_use,
        });
        assert_eq!(parse(&["--demo"]), closed(false, false));
        assert_eq!(parse(&["--resume", "abc-123"]), closed(false, false));
        assert_eq!(parse(&["--lang", "es"]), closed(false, false));
        assert_eq!(parse(&["--demo", "--resume", "x"]), closed(false, false));
    }

    #[test]
    fn a_flags_value_is_not_mistaken_for_a_command() {
        // `--resume version` must resume a session called "version", not print
        // the version and exit.
        assert_eq!(
            parse(&["--resume", "version"]),
            Ok(Cli::Tui {
                browser: false,
                computer_use: false
            })
        );
    }

    #[test]
    fn a_misspelled_flag_is_refused_instead_of_opening_the_interface() {
        let error = parse(&["--verison"]).expect_err("a typo must not start the TUI");
        assert!(
            error.message.contains("--verison"),
            "the message names the offending argument: {error:?}"
        );
    }

    #[test]
    fn colour_is_absent_from_the_text_when_it_is_turned_off() {
        // The test process has no terminal on stdout, so `use_colour` is false
        // and the rendered text must carry no escape sequences — which is what
        // makes `blazer help > file` readable.
        assert!(!help_text().contains('\x1b'));
        assert!(!version_text().contains('\x1b'));
    }

    #[test]
    fn the_version_line_is_machine_readable() {
        let first = version_text()
            .lines()
            .next()
            .unwrap_or_default()
            .to_string();
        assert_eq!(first, format!("blazer {}", version_number()));
    }

    /// Asked for 2026-09-17: "no sé qué build es la que tengo en el path".
    /// It was a fair question — every build ever made says `blazer 0.1.0`, so
    /// a binary that reproduces a bug cannot be told from one that fixes it.
    #[test]
    fn the_version_names_the_exact_commit_it_was_built_from() {
        assert_eq!(
            format_build_id("0.1.0", Some("a3793464")),
            "0.1.0 (a3793464)"
        );
    }

    /// The release number leads and the commit is the debug detail behind it —
    /// nothing else. A date or a dirty marker would just be noise next to a
    /// hash you can paste straight into the repo.
    #[test]
    fn the_commit_is_the_only_detail_added() {
        let id = format_build_id("0.1.0", Some("a3793464"));
        assert_eq!(id.matches(' ').count(), 1, "{id}");
        assert!(id.starts_with("0.1.0 ("), "{id}");
        assert!(id.ends_with(')'), "{id}");
    }

    /// Built from a tarball, or inside an image with no `.git`: say the plain
    /// version rather than invent a commit.
    #[test]
    fn without_git_it_falls_back_to_the_plain_version() {
        assert_eq!(format_build_id("0.1.0", None), "0.1.0");
        assert_eq!(format_build_id("0.1.0", Some("   ")), "0.1.0");
    }

    #[test]
    fn cli_outputs_share_the_startup_logo() {
        let error = ParseError {
            message: "unknown option".into(),
        };
        for text in [
            help_text(),
            error_text(&error),
            exit_text(Some("session-123")),
            exit_text(None),
        ] {
            for line in BLAZER_LOGO {
                assert_eq!(text.matches(line).count(), 1, "{text}");
            }
        }
    }

    /// Checked by running it, 2026-09-17: `blazer --version` printed its logo
    /// UNDER the version, upside down from every other command — the old test
    /// only counted that the logo appeared, never where. opencode's own CLI
    /// (`reference/opencode/packages/opencode/src/index.ts`) settles it: its
    /// version prints the number and nothing else. So does this one.
    #[test]
    fn the_version_is_the_number_and_carries_no_logo() {
        let text = version_text();
        for line in BLAZER_LOGO {
            assert!(!text.contains(line), "{text}");
        }
    }

    #[test]
    fn exit_keeps_the_resume_command_after_the_logo() {
        let text = exit_text(Some("session-123"));
        assert!(text.ends_with("\nResume this session with:\n  blazer --resume session-123\n"));
        assert!(!text.contains('\x1b'));
        assert!(!exit_text(None).contains("--resume"));
    }

    #[test]
    fn banner_respects_the_colour_setting() {
        let plain = banner(&Paint { colour: false });
        assert_eq!(plain, format!("\n{}\n", BLAZER_LOGO.join("\n")));
        let coloured = banner(&Paint { colour: true });
        for line in BLAZER_LOGO {
            assert!(coloured.contains(&format!("\x1b[1;38;5;33m{line}\x1b[0m")));
        }
    }

    #[test]
    fn help_lists_every_command_it_accepts() {
        let text = help_text();
        for command in [
            "version", "help", "update", "doctor", "report", "run", "agents", "reply", "attach", "mcp",
        ] {
            assert!(text.contains(command), "help never mentions {command}");
        }
    }

    /// Every program in a terminal answers `--help` on every subcommand — and
    /// with its own page, not the general one. Typing it used to say
    /// "No conozco la opción «--help»" (seen 15-11, when `blazer run` shipped).
    #[test]
    fn every_subcommand_answers_help_with_its_own_options() {
        let pages: &[(&str, &[&str])] = &[
            (
                "run",
                &[
                    "--cwd",
                    "--model",
                    "--provider",
                    "--mode",
                    "--profile",
                    "--connection",
                    "--name",
                    "--max-cost",
                    "--max-steps",
                    "--output",
                    "--wait-replies",
                ],
            ),
            ("agents", &["serve", "list", "show", "watch", "send", "stop", "rename"]),
            ("agents serve", &["--daemon"]),
            ("agents list", &[]),
            ("agents show", &["<nombre>"]),
            ("agents watch", &["--jsonl", "--events", "--once"]),
            ("agents send", &["<nombre>", "<mensaje>"]),
            ("agents stop", &["<nombre>"]),
            ("agents rename", &["<nombre>", "<nuevo>"]),
            ("reply", &["--allow", "--deny", "--answer"]),
            ("attach", &["<nombre>"]),
            ("mcp", &[]),
            ("update", &["--check"]),
            ("doctor", &[]),
            ("report", &[]),
            ("version", &[]),
        ];

        for (topic, options) in pages {
            for flag in ["--help", "-h"] {
                let mut argv: Vec<&str> = topic.split(' ').collect();
                argv.push(flag);
                match parse(&argv) {
                    Ok(Cli::HelpFor(asked)) => {
                        assert_eq!(&asked, topic, "`blazer {}` shows its own page", argv.join(" "))
                    }
                    other => panic!(
                        "`blazer {}` must answer {flag}, got {other:?}",
                        argv.join(" ")
                    ),
                }
            }
            let text = command_help(topic);
            assert!(
                text.contains(topic),
                "the page for `{topic}` names the command:\n{text}"
            );
            for option in *options {
                assert!(
                    text.contains(option),
                    "the page for `{topic}` never mentions {option}:\n{text}"
                );
            }
        }
    }

    /// Two tables, one help: a command or an option that is only in one of them
    /// is an option half of the people never hear about.
    #[test]
    fn the_help_says_the_same_in_both_languages() {
        for topic in [
            "run", "agents", "agents serve", "agents list", "agents show", "agents watch",
            "agents send", "agents stop", "agents rename", "reply", "attach", "mcp", "connector",
            "connector check", "chatgpt", "chatgpt push-login", "update", "doctor", "report",
            "version",
        ] {
            let (_, _, english) = english_page(topic).expect(topic);
            let (_, _, spanish) = spanish_page(topic).expect(topic);
            let flags = |rows: &[(&'static str, &'static str)]| {
                rows.iter()
                    .map(|(name, _)| name.split(' ').next().unwrap_or_default())
                    .map(|word| if word.starts_with(['<', '[']) { "<>" } else { word })
                    .collect::<Vec<_>>()
            };
            assert_eq!(flags(english), flags(spanish), "{topic}");
        }
    }

    #[test]
    fn an_english_speaker_reads_no_spanish() {
        blazer_common::lang::with_spanish(false, || {
            let mut text = help_text() + &version_text();
            for topic in ["run", "agents", "agents send", "connector check", "update"] {
                text += &command_help(topic);
            }
            for wrong in [
                &["--verison"][..], &["run"], &["run", "--nope"], &["agents"], &["agents", "nope"],
                &["reply"], &["attach"], &["connector", "nope"], &["chatgpt"],
            ] {
                text += &error_text(&parse(wrong).expect_err("a mistake"));
            }
            for spanish in ["Uso", "USO", "COMANDOS", "OPCIONES", "necesita", "conozco", "«", "ayuda", "ó", "á"] {
                assert!(!text.contains(spanish), "«{spanish}» in:\n{text}");
            }
            assert!(text.contains("USAGE") && text.contains("needs"));
        });
    }

    /// `--help` after a flag that takes a value IS that value: `--cwd -h` is a
    /// folder called `-h`, not a cry for help.
    #[test]
    fn help_is_not_read_as_the_value_of_a_flag() {
        assert_eq!(
            parse(&["run", "--cwd", "-h", "arregla"]),
            Ok(Cli::Run(RunOptions {
                prompt: "arregla".into(),
                cwd: Some("-h".into()),
                output: "text".into(),
                ..RunOptions::default()
            }))
        );
    }

    /// The page a subcommand shows is a page of its own, not the general help
    /// with a different title: `blazer agents watch --help` must not send the
    /// reader through `blazer help`'s command list to find `--jsonl`.
    #[test]
    fn a_nested_page_is_not_the_parent_one() {
        let agents = command_help("agents");
        let watch = command_help("agents watch");
        assert_ne!(agents, watch);
        assert!(watch.contains("--jsonl") && !agents.contains("--jsonl"));
    }

    /// `blazer chatgpt push-login <servidor>`: the copy that makes the official
    /// path usable on a machine with no browser.
    #[test]
    fn chatgpt_push_login_takes_the_server_and_the_language() {
        assert_eq!(
            parse(&["chatgpt", "push-login", "https://server.example"]),
            Ok(Cli::Chatgpt(ChatgptCommand::PushLogin {
                server: Some("https://server.example".into()),
                lang: None,
            }))
        );
        // Absent: the one in `client.toml`, resolved at run time.
        assert_eq!(
            parse(&["chatgpt", "push-login", "--lang", "en"]),
            Ok(Cli::Chatgpt(ChatgptCommand::PushLogin {
                server: None,
                lang: Some("en".into()),
            }))
        );
    }

    #[test]
    fn chatgpt_without_a_known_order_is_a_usage_error() {
        // Opening the TUI would hide the mistake until the person notices the
        // command never ran.
        assert!(parse(&["chatgpt"]).is_err());
        assert!(parse(&["chatgpt", "push"]).is_err());
        assert!(parse(&["chatgpt", "push-login", "a", "b"]).is_err());
    }

    #[test]
    fn the_chatgpt_page_exists_and_is_its_own() {
        let page = command_help("chatgpt push-login");
        assert!(page.contains("push-login"));
        assert!(page.contains("127.0.0.1"));
    }
}

