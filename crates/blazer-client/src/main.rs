// Use mimalloc so freed memory is returned to the OS. With the default glibc
// allocator, RSS balloons after tool-call bursts (per-tool workspace snapshots +
// file contents) and never shrinks back; mimalloc keeps RSS tracking live usage.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use anyhow::Result;
use crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture, KeyboardEnhancementFlags,
        PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        disable_raw_mode, enable_raw_mode, supports_keyboard_enhancement, EnterAlternateScreen,
        LeaveAlternateScreen,
    },
};
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io::{self, BufWriter};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

mod chatgpt_cli;
mod cli;
mod connector_check;
mod dictation;
mod doctor;
mod log_filter;
mod logrotate;
mod problems;
mod report;
mod tui;
mod update;

mod agents_proto;
mod host;
mod neighbours;
mod server_mcp;
mod memory_dirs;
mod folder_link;
mod run;
mod agents_cli;
mod mcp_stdio;
mod server_agent;
mod server_link;
mod attach;
mod remote_link;

#[cfg(feature = "demo")]
mod demo;

/// Kitty keyboard protocol flags pushed on startup when the terminal supports
/// them. See the comment at the call site for why DISAMBIGUATE_ESCAPE_CODES
/// and REPORT_ALL_KEYS_AS_ESCAPE_CODES are both needed for Ctrl/Shift+Enter.
///
/// REPORT_ALTERNATE_KEYS matters for plain typing, not just those shortcuts:
/// once REPORT_ALL_KEYS_AS_ESCAPE_CODES is on, every key — including a plain
/// shifted character — arrives as a CSI-u sequence instead of pre-translated
/// UTF-8 text. Per crossterm's own parser (event/sys/unix/parse.rs), the
/// PRIMARY codepoint in that sequence is the base/unshifted key; the
/// layout-correct shifted character only rides along as a SECOND codepoint,
/// and only if REPORT_ALTERNATE_KEYS was requested. Without it, Shift+7 on a
/// Spanish layout (which should type "/") arrives as base-key "7" + a Shift
/// modifier crossterm can't resolve, and the plain-text input handler in
/// run_loop.rs inserts "7" literally. REPORT_ALL_KEYS_AS_ESCAPE_CODES alone
/// (added 2026-07-06 for the steer gesture) silently broke this for every
/// non-US layout where Shift changes the character rather than just casing.
fn keyboard_enhancement_flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
}

#[cfg(test)]
mod tests {
    use super::*;

    // Regression lock (2026-07-11 live report: Shift+7 typed "7" instead of
    // "/" on a Spanish keyboard layout). See the doc comment on
    // `keyboard_enhancement_flags` for the full root-cause trace through
    // crossterm's own CSI-u parser.
    #[test]
    fn keyboard_enhancement_flags_requests_alternate_keys_for_non_us_layouts() {
        let flags = keyboard_enhancement_flags();
        assert!(
            flags.contains(KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS),
            "without this flag, Shift+<key> on non-US layouts loses the \
             layout-correct character once REPORT_ALL_KEYS_AS_ESCAPE_CODES \
             forces every key through the CSI-u path"
        );
        assert!(flags.contains(KeyboardEnhancementFlags::REPORT_EVENT_TYPES));
        // Don't regress the two flags the 2026-07-06 fix already established.
        assert!(flags.contains(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES));
        assert!(flags.contains(KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES));
    }
}

/// The spending ledger: one line per model call in ~/.blazer/ledger (`/cost`
/// reads it). Off in tests and library use; on in every process that calls
/// models — the TUI and the headless host alike — unless `BLAZER_LEDGER` says
/// off, which is the same switch the server obeys.
fn activate_spending_ledger() {
    if !blazer_common::ledger::ledger_enabled() {
        return;
    }
    if let Some(dir) = blazer_common::ledger::default_dir() {
        blazer_common::ledger::activate(dir);
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // The one disk touch allowed above the block below: Windows cannot
    // overwrite a running binary, so an update renames the old one aside and
    // the leftover stays locked until its process ends. Silently, and never
    // failing, so it cannot get in the way of `--version` either.
    #[cfg(windows)]
    update::sweep_old_executables();

    // What this process is gets decided BEFORE anything touches the terminal
    // or the disk. `blazer --version` used to rotate the log, sweep the temp
    // directory, refresh the model catalog and enter the alternate screen on
    // its way to printing one line — and with no TTY attached it never got
    // that far, failing with ENXIO instead. Everything below this block is the
    // interactive path and only the interactive path.
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // Before anything is said, a usage error included.
    tui::i18n::speak(&tui::i18n::resolve_lang());
    // The doors `blazer --browser` and `--computer-use` open for the sessions
    // this process starts (lote 222). Only the TUI arm reads them; every other
    // arm returns below.
    let mut startup_tools = blazer_core::tools::SessionTools::CLOSED;
    match cli::parse(&argv) {
        Ok(cli::Cli::Tui {
            browser,
            computer_use,
        }) => {
            startup_tools.browser = browser;
            startup_tools.computer_use = computer_use;
        }
        Ok(cli::Cli::Version) => {
            print!("{}", cli::version_text());
            return Ok(());
        }
        Ok(cli::Cli::Help) => {
            print!("{}", cli::help_text());
            return Ok(());
        }
        // `blazer run --help` and the rest: a page per subcommand, and exit 0
        // — asking for help is never a mistake.
        Ok(cli::Cli::HelpFor(topic)) => {
            print!("{}", cli::command_help(&topic));
            return Ok(());
        }
        Ok(cli::Cli::Update { check_only }) => return update::run_cli(check_only).await,
        Ok(cli::Cli::Doctor) => return doctor::run().await,
        Ok(cli::Cli::Report) => return report::run(),
        // `blazer connector check`: a person writing a connector wants to know
        // whether it is ready, and the answer is an exit code as much as a
        // report, so a script can tell.
        Ok(cli::Cli::Connector(cli::ConnectorCommand::Check { target, lang })) => {
            let lang = lang
                .as_deref()
                .and_then(connector_check::Lang::parse)
                .unwrap_or_else(connector_check::Lang::from_env);
            let report = match connector_check::check(lang, &target).await {
                Ok(report) => report,
                Err(error) => {
                    let paint = cli::Paint::new();
                    let (head, tail) = match lang {
                        connector_check::Lang::Es => (
                            format!("No se pudo hablar con «{target}»."),
                            format!("{error}"),
                        ),
                        connector_check::Lang::En => (
                            format!("Could not talk to «{target}»."),
                            format!("{error}"),
                        ),
                    };
                    eprintln!("{}\n{}", paint.warn(&head), tail);
                    std::process::exit(1);
                }
            };
            print!("{}", report.render(&cli::Paint::new()));
            std::process::exit(if report.problems() == 0 { 0 } else { 1 });
        }
        // Headless agents spend money too. These two arms used to return
        // before the ledger was switched on below, so from 15-11 (when they
        // were born) not one headless call reached `/cost` (found 28-11).
        Ok(cli::Cli::Run(options)) => {
            activate_spending_ledger();
            // What this run was told to use. A `--connection` flag wins; with
            // none, the file decides, exactly as the agent itself resolves it.
            let requested = options.connection.clone();
            let code = run::run_cli(options).await?;
            // A headless run may never show a screen, so this is the one moment
            // it can hand what it booked to the server's book. Best effort: the
            // exit code is the run's, not the sync's, and nothing pending is
            // lost — the cursor did not move, so the next start sends it.
            let connection = tui::App::connection_on_disk();
            let mode = requested
                .or_else(|| connection.mode.clone())
                .unwrap_or_else(|| "direct".into());
            server_agent::upload_pending_spend(
                &mode,
                connection.server_url.as_deref(),
                connection.auth_namespace.as_deref(),
            )
            .await;
            std::process::exit(code);
        }
        Ok(cli::Cli::Agents(command)) => {
            // `blazer agents serve` is the daemon the MCP's agents run in.
            activate_spending_ledger();
            let code = agents_cli::run_cli(command).await?;
            std::process::exit(code);
        }
        Ok(cli::Cli::Reply(options)) => {
            let code = agents_cli::reply_cli(options).await?;
            std::process::exit(code);
        }
        Ok(cli::Cli::Chatgpt(command)) => {
            let code = chatgpt_cli::run_cli(command).await?;
            std::process::exit(code);
        }
        Ok(cli::Cli::Mcp) => {
            let code = mcp_stdio::run_cli().await?;
            std::process::exit(code);
        }
        Ok(cli::Cli::Attach { name }) => {
            let code = attach::attach_cli(&name).await?;
            std::process::exit(code);
        }
        Err(error) => {
            eprint!("{}", cli::error_text(&error));
            // 2, not 1: by convention a usage error is distinct from a command
            // that ran and failed, and wrapper scripts do tell them apart.
            std::process::exit(2);
        }
    }

    // File logger — writes to ~/.blazer/tui.log so the TUI screen isn't polluted.
    // Enable with: RUST_LOG=debug cargo run -p blazer-client
    // Tail live:   tail -f ~/.blazer/tui.log
    let log_path = blazer_core::blazer_dir().join("tui.log");
    // Debug-level logging grows without bound (488MB observed); keep at most
    // one ~10MB previous generation, rotated on the way in AND as the session
    // writes — see `logrotate`.
    if let Ok(log_file) = logrotate::RotatingLogWriter::open(&log_path, 10 * 1024 * 1024) {
        // Default to "debug" so logs appear without needing RUST_LOG set, but
        // with the loud dependencies pulled down to warn — see log_filter for
        // the measurements. Override the lot with RUST_LOG.
        let filter = EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| EnvFilter::new(log_filter::default_directives()));
        tracing_subscriber::registry()
            .with(
                fmt::layer()
                    .with_writer(log_file)
                    .with_ansi(false),
            )
            .with(problems::ProblemLayer)
            .with(filter)
            .init();
    }
    // What `blazer report` will count, and the marker that says this start has
    // not finished yet.
    problems::begin(blazer_core::blazer_dir());

    activate_spending_ledger();

    // Sweep stale tool scratch files (~/.blazer/tmp: bash spills, browser +
    // computer-use screenshots, background-task logs) older than 7 days. The
    // server does this at startup; the client — where browser/computer-use
    // actually run and accumulate these — never did, so they leaked until the
    // OS cleared /tmp on reboot. Non-blocking so the TUI starts immediately.
    tokio::task::spawn_blocking(blazer_core::tools::bash::cleanup_old_tmp_files);

    // Refresh the models.dev catalog cache in the background if it's stale, so
    // DIRECT mode (no server) resolves per-model context/vision from a fresh
    // catalog instead of an empty/old cache. The server already does this; the
    // client never did, so e.g. mimo-v2.5 fell back to a wrong context locally.
    // Non-blocking: the TUI starts immediately; the next session picks it up.
    tokio::spawn(async {
        let _ = blazer_common::models_dev::refresh_cache_if_stale().await;
    });

    // Parse args
    let args: Vec<String> = std::env::args().collect();
    let demo_mode = args.contains(&"--demo".to_string());

    // --resume <session-id>
    let resume_session_id = args
        .windows(2)
        .find(|w| w[0] == "--resume")
        .map(|w| w[1].clone());

    // Setup terminal
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        EnableFocusChange,
    )?;
    // Without this, Ctrl+Enter/Ctrl+Shift+Enter are indistinguishable from plain
    // Enter over legacy terminal encoding (both are CR/0x0D — there's no separate
    // "Ctrl+Enter" byte sequence, unlike e.g. Ctrl+Backspace which legacy-maps to
    // Ctrl+H). Reported live 2026-07-01: Reminder/Steer messages sent via
    // Ctrl+Enter were silently falling through to the plain-Enter handler and
    // queuing as a normal message instead of injecting via HostMessage::Reminder.
    // Kitty (and other modern terminals) support disambiguating this, but only if
    // the app opts in via this escape sequence — kitty's own protocol support
    // doesn't help unless we ask for it.
    // DISAMBIGUATE_ESCAPE_CODES alone still left Ctrl+Enter/Shift+Enter/
    // Ctrl+Shift+Enter unreliable in practice (reported live 2026-07-06: the
    // steer gesture fell through to plain-Enter even on a capable terminal).
    // REPORT_ALL_KEYS_AS_ESCAPE_CODES is what actually makes every modified
    // key arrive as a distinct CSI-u sequence instead of relying on
    // disambiguation-on-demand. Terminals that don't support the Kitty
    // protocol at all (e.g. VSCode's integrated terminal) still won't see
    // this — `!steer`/`!reminder` text prefixes are the reliable fallback
    // there, unrelated to this flag. See `keyboard_enhancement_flags`'s doc
    // comment for why REPORT_ALTERNATE_KEYS has to ride along with it.
    // Ask the terminal which picture protocol it speaks (Kitty, Sixel, iTerm2) and
    // how big a cell is. Must happen now: raw mode is on, and nothing else is
    // reading the keyboard yet.
    problems::step(problems::Step::Keyboard);
    tui::detect_image_picker();
    let keyboard_enhancement_supported = tui::should_enable_keyboard_enhancement(
        supports_keyboard_enhancement().unwrap_or(false),
    );
    if keyboard_enhancement_supported {
        execute!(
            stdout,
            PushKeyboardEnhancementFlags(keyboard_enhancement_flags())
        )?;
    }
    // Wrap stdout in a large BufWriter so a whole frame is written in a single
    // syscall. On Windows the console (ConPTY) is extremely slow with many small
    // writes — ratatui queues one write per cell/style change, so without buffering
    // a single redraw becomes hundreds of WriteConsole calls (~1fps). On Linux the
    // pty makes those writes cheap, which is why only Windows is affected.
    let backend = tui::rehome::Rehome::new(CrosstermBackend::new(BufWriter::with_capacity(
        256 * 1024,
        stdout,
    )));
    let mut terminal = Terminal::new(backend)?;

    // The window was closed or the process was asked to stop: neither goes
    // through the teardown below, and the commands the tools started no longer
    // share this process's group, so the terminal's hangup does not reach them.
    // Stop them here before leaving.
    let mut quit = blazer_core::tools::process_tree::QuitSignals::listen();
    tokio::spawn(async move {
        quit.received().await;
        // Asked to leave: not a start that broke, however early it was.
        problems::started();
        problems::flush();
        blazer_core::tools::process_tree::stop_all().await;
        let _ = disable_raw_mode();
        std::process::exit(1);
    });

    problems::step(problems::Step::Interface);

    // Run app
    let res = if demo_mode {
        problems::started();
        #[cfg(feature = "demo")]
        {
            demo::run_demo(&mut terminal).await.map(|_| None)
        }
        #[cfg(not(feature = "demo"))]
        {
            eprintln!("Demo mode not available. Rebuild with --features demo");
            Ok(None)
        }
    } else {
        // A panic in the interface's own loop unwinds through here. Its hook
        // writes nothing on the terminal, so without this the program left the
        // screen in raw mode and said not one word about why it was gone.
        use futures::FutureExt;
        std::panic::AssertUnwindSafe(tui::run_app(
            &mut terminal,
            resume_session_id,
            keyboard_enhancement_supported,
            startup_tools,
        ))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "internal failure; the trace is in {}",
                log_path.display()
            ))
        })
    };
    if let Err(error) = &res {
        problems::record_exit(error);
    }
    problems::flush();

    // Close any live swarm members / async subagents so their parked
    // spawn_blocking threads exit. A multi-thread tokio runtime waits for
    // blocking threads on drop, so without this the process hangs after the
    // teardown below (the double-Ctrl+C "stays on the resume line" hang).
    // Done BEFORE the terminal teardown so even a teardown error can't hang.
    blazer_core::swarm_registry::close_all_sessions();

    // Stop what the tools left running — background tasks the model started on
    // purpose included. Once Blazer is gone nobody can read their status, and a
    // build left behind keeps the machine busy for hours (its log stays in
    // ~/.blazer/tmp). Polite signal first, then the final one.
    blazer_core::tools::process_tree::stop_all().await;

    // The audio of a failed dictation is kept for one retry, and for the run
    // that kept it: closing Blazer takes it too (decision of 11-12, 24.2).
    tui::forget_the_kept_audio();

    // Restore terminal
    disable_raw_mode()?;
    if keyboard_enhancement_supported {
        execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags)?;
    }
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste,
        DisableFocusChange,
    )?;
    terminal.show_cursor()?;

    match res {
        Ok(Some(session_id)) => {
            print!("{}", cli::exit_text(Some(&session_id)));
        }
        Ok(None) => print!("{}", cli::exit_text(None)),
        Err(err) => {
            print!("{}", cli::exit_text(None));
            eprintln!("Error: {:?}", err);
            eprintln!("{}", report::hint());
        }
    }

    // Backstop: the terminal is restored and sessions flush per-append, so exit
    // now rather than returning into the tokio runtime drop — which would block
    // on any remaining spawn_blocking thread we didn't account for. Standard
    // pattern for TUIs with background work; guarantees the process terminates.
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}
