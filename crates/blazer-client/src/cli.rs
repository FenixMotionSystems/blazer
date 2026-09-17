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

use crate::tui::utils::BLAZER_LOGO;

/// What the user asked for on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Open the interactive interface. The default, and what every invocation
    /// that existed before this module still resolves to.
    Tui,
    Version,
    Help,
    /// Look for a newer release; install it unless `check_only`.
    Update { check_only: bool },
    /// Report on the installation so a bug report can carry facts.
    Doctor,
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
const TUI_FLAGS_WITHOUT_VALUE: &[&str] = &["--demo", "--computer-use", "--browser"];
const TUI_FLAGS_WITH_VALUE: &[&str] = &["--resume", "--lang"];

/// Read the command line.
///
/// `args` is argv WITHOUT the program name. Order of resolution: a subcommand
/// in first position wins, then `--version`/`--help` anywhere (people write
/// them last as often as first), then the TUI.
pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Cli, ParseError> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();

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
                message: format!("No conozco la opción «{arg}»."),
            });
        }
        index += 1;
    }

    Ok(Cli::Tui)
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
    if let Some(details) = build_details(
        option_env!("BLAZER_GIT_SHA"),
        option_env!("BLAZER_GIT_DIRTY") == Some("1"),
        option_env!("BLAZER_BUILD_DATE"),
    ) {
        let _ = writeln!(out, "{}    {}", paint.dim("commit"), details);
    }
    let _ = writeln!(
        out,
        "{}  {} {}",
        paint.dim("plataforma"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    out.push_str(&banner(&paint));
    out
}

/// The version this binary was built as.
pub fn version_number() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Spell out which build this is, not just which release it belongs to.
///
/// Asked for 2026-09-17: every Blazer ever compiled answers `blazer 0.1.0`, so
/// when a build misbehaves there is no way to say whether the fix is in it.
/// Pure so the shape is tested; `build.rs` supplies the facts.
fn format_build_id(version: &str, hash: Option<&str>, dirty: bool, date: Option<&str>) -> String {
    match build_details(hash, dirty, date) {
        Some(details) => format!("{version} ({details})"),
        None => version.to_string(),
    }
}

/// Everything about this build except its release number, or `None` when the
/// build had no git to ask.
fn build_details(hash: Option<&str>, dirty: bool, date: Option<&str>) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(hash) = hash.map(str::trim).filter(|value| !value.is_empty()) {
        parts.push(hash.to_string());
    }
    if let Some(date) = date.map(str::trim).filter(|value| !value.is_empty()) {
        parts.push(date.to_string());
    }
    if parts.is_empty() {
        return None;
    }
    if dirty {
        // Said in full rather than a `-dirty` suffix: whoever reads this is
        // deciding whether the binary matches the commit, and this is exactly
        // the case where it does not.
        parts.push("con cambios sin commitear".to_string());
    }
    Some(parts.join(" "))
}

/// This build, as `build.rs` recorded it: `0.1.0 (a3793464 2026-09-17)`.
pub fn build_id() -> String {
    format_build_id(
        version_number(),
        option_env!("BLAZER_GIT_SHA"),
        option_env!("BLAZER_GIT_DIRTY") == Some("1"),
        option_env!("BLAZER_BUILD_DATE"),
    )
}

/// `blazer help`.
pub fn help_text() -> String {
    let paint = Paint::new();
    let mut out = banner(&paint);

    let _ = writeln!(
        out,
        "  {}  {}\n",
        "Un agente de programación que vive en tu terminal.",
        paint.dim(&format!("v{}", version_number()))
    );

    let _ = writeln!(out, "{}", paint.bold("USO"));
    let _ = writeln!(
        out,
        "  blazer                       {}",
        paint.dim("abre la interfaz")
    );
    let _ = writeln!(
        out,
        "  blazer <comando> [opciones]\n"
    );

    let _ = writeln!(out, "{}", paint.bold("COMANDOS"));
    for (name, description) in [
        ("version", "La versión instalada, el commit y la plataforma."),
        ("help", "Esto."),
        ("update", "Busca una versión nueva y la instala. --check solo mira."),
        ("doctor", "Revisa instalación, configuración y credenciales."),
    ] {
        let _ = writeln!(out, "  {:<12} {}", paint.brand(name), description);
    }
    out.push('\n');

    let _ = writeln!(out, "{}", paint.bold("OPCIONES DE LA INTERFAZ"));
    for (flag, description) in [
        ("--resume <id>", "Reabre una sesión guardada."),
        ("--lang <es|en>", "Fuerza el idioma."),
        ("--browser", "Habilita las herramientas de navegador."),
        ("--computer-use", "Habilita ratón, teclado y capturas."),
        ("--demo", "Modo demostración."),
    ] {
        let _ = writeln!(out, "  {:<16} {}", paint.brand(flag), description);
    }
    out.push('\n');

    let _ = writeln!(
        out,
        "  {}",
        paint.dim("Dentro de la interfaz, /help lista los atajos y las herramientas.")
    );
    out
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
        paint.dim("Prueba «blazer help» para ver lo que acepta.")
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
        assert_eq!(parse::<&str>(&[]), Ok(Cli::Tui));
    }

    #[test]
    fn subcommands_win_from_the_first_position() {
        assert_eq!(parse(&["version"]), Ok(Cli::Version));
        assert_eq!(parse(&["help"]), Ok(Cli::Help));
        assert_eq!(parse(&["doctor"]), Ok(Cli::Doctor));
        assert_eq!(
            parse(&["update"]),
            Ok(Cli::Update { check_only: false })
        );
        assert_eq!(
            parse(&["upgrade"]),
            Ok(Cli::Update { check_only: false }),
            "both spellings, because people type both"
        );
    }

    #[test]
    fn update_can_be_asked_to_only_look() {
        assert_eq!(parse(&["update", "--check"]), Ok(Cli::Update { check_only: true }));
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
        assert_eq!(parse(&["--demo"]), Ok(Cli::Tui));
        assert_eq!(parse(&["--resume", "abc-123"]), Ok(Cli::Tui));
        assert_eq!(parse(&["--lang", "es"]), Ok(Cli::Tui));
        assert_eq!(
            parse(&["--browser", "--computer-use", "--resume", "x"]),
            Ok(Cli::Tui)
        );
    }

    #[test]
    fn a_flags_value_is_not_mistaken_for_a_command() {
        // `--resume version` must resume a session called "version", not print
        // the version and exit.
        assert_eq!(parse(&["--resume", "version"]), Ok(Cli::Tui));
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
        let first = version_text().lines().next().unwrap_or_default().to_string();
        assert_eq!(first, format!("blazer {}", version_number()));
    }

    /// Asked for 2026-09-17: "no sé qué build es la que tengo en el path".
    /// It was a fair question — every build ever made says `blazer 0.1.0`, so
    /// a binary that reproduces a bug cannot be told from one that fixes it.
    #[test]
    fn the_version_names_the_exact_commit_it_was_built_from() {
        assert_eq!(
            format_build_id("0.1.0", Some("a3793464"), false, Some("2026-09-17")),
            "0.1.0 (a3793464 2026-09-17)"
        );
    }

    /// A build made from an edited tree is not the commit it claims, and that
    /// is exactly the build most likely to be in someone's PATH mid-session.
    #[test]
    fn a_build_from_an_edited_tree_says_so() {
        let id = format_build_id("0.1.0", Some("a3793464"), true, Some("2026-09-17"));
        assert!(id.contains("a3793464"), "{id}");
        assert!(id.contains("con cambios sin commitear"), "{id}");
    }

    /// Built from a tarball, or inside an image with no `.git`: say the plain
    /// version rather than invent a commit.
    #[test]
    fn without_git_it_falls_back_to_the_plain_version() {
        assert_eq!(format_build_id("0.1.0", None, false, None), "0.1.0");
        assert_eq!(
            format_build_id("0.1.0", None, false, Some("2026-09-17")),
            "0.1.0 (2026-09-17)"
        );
    }

    #[test]
    fn cli_outputs_share_the_startup_logo() {
        let error = ParseError {
            message: "unknown option".into(),
        };
        for text in [
            help_text(),
            version_text(),
            error_text(&error),
            exit_text(Some("session-123")),
            exit_text(None),
        ] {
            for line in BLAZER_LOGO {
                assert_eq!(text.matches(line).count(), 1, "{text}");
            }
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
        for command in ["version", "help", "update", "doctor"] {
            assert!(text.contains(command), "help never mentions {command}");
        }
    }
}
