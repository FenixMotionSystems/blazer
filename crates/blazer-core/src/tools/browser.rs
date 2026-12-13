use serde::Deserialize;
use std::sync::Arc;

// The browser session's `closing` flag is the only user, and the session
// itself is feature-gated.
#[cfg(feature = "browser")]
use std::sync::atomic::Ordering;

#[cfg(feature = "browser")]
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
#[cfg(feature = "browser")]
use chromiumoxide::page::ScreenshotParams;

// ─── Input types ──────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BrowserOpenArgs {
    #[serde(default)]
    pub url: Option<String>,
    /// Run Chromium headless (no visible window). Default: headed.
    #[serde(default)]
    pub headless: Option<bool>,
    /// Connect to an existing Chrome instance via its remote-debugging URL (e.g. http://localhost:9222).
    /// When set, launches no new browser — attaches to the user's running Chrome.
    #[serde(default)]
    pub connect_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserNavigateArgs {
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct BrowserScreenshotArgs {
    #[serde(default)]
    pub full_page: Option<bool>,
    #[serde(default)]
    pub selector: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserClickArgs {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub x: Option<i64>,
    #[serde(default)]
    pub y: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserTypeArgs {
    pub text: String,
    #[serde(default)]
    pub selector: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserEvaluateArgs {
    pub script: String,
}

#[derive(Debug, Deserialize)]
pub struct BrowserContentArgs {
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserResizeArgs {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct BrowserConsoleArgs {
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub max_chars: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
pub struct BrowserSnapshotArgs {
    #[serde(default)]
    pub max_chars: Option<usize>,
}

// ─── Viewport helper (used in both impl and tests) ────────────────────────────

pub fn resolve_viewport(args: &BrowserResizeArgs) -> (u32, u32) {
    if let Some(preset) = &args.preset {
        return match preset.as_str() {
            "mobile" => (375, 667),
            "tablet" => (768, 1024),
            _ => (1280, 800), // desktop is default
        };
    }
    let w = args.width.unwrap_or(1280);
    let h = args.height.unwrap_or(800);
    (w, h)
}

// ─── Browser and driver detection ────────────────────────────────────────────

mod detect;

pub use detect::BrowserProtocol;
pub use detect::DetectedBrowser;
pub use detect::{detect_browsers, detect_browsers_with, normalize_browser_id};

/// The executable the CDP-only paths of this file launch when nobody has
/// chosen a browser yet: Chromium when it is there, then Chrome, then any
/// other Chromium-family browser. The selector and the engines choose by
/// `DetectedBrowser`; this is the door for the code that predates them.
#[cfg(feature = "browser")]
pub(crate) fn find_chromium_binary() -> Option<std::path::PathBuf> {
    let cdp = detect_browsers()
        .into_iter()
        .filter(|browser| browser.protocol == BrowserProtocol::Cdp)
        .collect::<Vec<_>>();
    cdp.iter()
        .find(|browser| browser.id == "chromium")
        .or_else(|| cdp.first())
        .and_then(|browser| browser.executable.clone())
}

/// Whether this machine can drive a browser at all: what `web_fetch` with
/// `render: true` and the browser tools answer when it is false depends on
/// the caller, but the question itself is one place.
pub fn any_usable_browser() -> bool {
    detect_browsers().iter().any(|browser| browser.usable())
}

#[cfg(feature = "browser")]
fn selected_browser_preference() -> Option<String> {
    std::env::var("BLAZER_BROWSER")
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

/// Which browser to drive, given the rows detection found and the choices
/// in force. Pure, so the policy is testable without touching the machine:
/// the selector's memory wins, then `BLAZER_BROWSER` (the escape hatch for a
/// surface with no selector), then the only browser installed is used
/// without asking. Several installed and no choice is an error that tells
/// the person where to pick, not a silent default that opens a window they
/// did not expect.
pub fn select_from(
    browsers: &[DetectedBrowser],
    preference: Option<&str>,
    env_preference: Option<&str>,
) -> anyhow::Result<DetectedBrowser> {
    let installed = browsers
        .iter()
        .map(|browser| browser.id)
        .collect::<Vec<_>>()
        .join(", ");
    // The selector's memory first, the env var second: a BLAZER_BROWSER
    // left over from before the selector existed must not silently
    // override the pick the person made in the UI.
    for choice in [preference, env_preference] {
        let Some(choice) = choice
            .map(normalize_browser_id)
            .filter(|choice| !choice.is_empty())
        else {
            continue;
        };
        let Some(browser) = browsers.iter().find(|browser| browser.id == choice) else {
            return Err(anyhow::anyhow!(
                "La elección de navegador «{choice}» no coincide con ningún navegador \
                 instalado (instalados: {installed}). Elígela otra vez con «/tools browser \
                 choose» en la TUI, con Ajustes en la web, o fija BLAZER_BROWSER a uno de \
                 ellos.\nThe saved browser choice «{choice}» matches none of the installed \
                 browsers ({installed})."
            ));
        };
        if !browser.usable() {
            return Err(anyhow::anyhow!(missing_driver_message(browser)));
        }
        return Ok(browser.clone());
    }

    match browsers {
        [] => Err(anyhow::anyhow!(
            "No se ha detectado ningún navegador que Blazer pueda manejar. Instala uno \
             compatible (Chrome, Chromium, Edge, Brave, Firefox…) y vuelve a intentarlo. \
             Guía de Blazer: https://github.com/FenixMotionSystems/blazer/blob/main/docs/guides/power-users/browser-drivers.md"
        )),
        // One installed browser is used without asking, whatever
        // transport it needs; one whose driver is missing explains that
        // instead of pretending to start.
        [browser] if browser.usable() => Ok(browser.clone()),
        [browser] => Err(anyhow::anyhow!(missing_driver_message(browser))),
        // Installed browsers are deliberately ambiguous even when one of
        // them is missing its driver: only the person can decide whether
        // to use the other one or to install the missing driver.
        many => Err(anyhow::anyhow!(
            "Hay varios navegadores instalados: {}. Elige uno y Blazer lo recuerda: \
             «/tools browser choose» en la TUI, Ajustes en la web, o fija \
             BLAZER_BROWSER=<id> y vuelve a intentarlo.\nSeveral browsers are installed; \
             pick one and Blazer remembers it.",
            many.iter()
                .map(|browser| {
                    format!(
                        "{} ({})",
                        browser.id,
                        if browser.usable() { "listo" } else { "falta el driver" }
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn browser_driver_url(id: &str) -> &'static str {
    match id {
        "firefox" | "firefox-esr" | "librewolf" => {
            "https://firefox-source-docs.mozilla.org/testing/geckodriver/"
        }
        "edge" => "https://learn.microsoft.com/microsoft-edge/webdriver/",
        "safari" => "https://developer.apple.com/documentation/webkit/about_webdriver_for_safari",
        _ => "https://developer.chrome.com/docs/chromedriver/",
    }
}

fn browser_driver_name(id: &str) -> &'static str {
    match id {
        "firefox" | "firefox-esr" | "librewolf" => "geckodriver",
        "edge" => "msedgedriver",
        "safari" => "safaridriver",
        // Chrome, Chromium and Brave drive over CDP: no driver at all.
        _ => "ningún driver adicional (CDP)",
    }
}

fn browser_install_hint(id: &str) -> &'static str {
    match id {
        "firefox" | "firefox-esr" | "librewolf" => {
            "Instala geckodriver con tu gestor de paquetes o desde la documentación oficial y añade el binario a PATH."
        }
        "edge" => {
            "Instala msedgedriver desde la documentación oficial, usando una versión compatible con Edge, y añade el binario a PATH."
        }
        "safari" => {
            "Activa Allow Remote Automation en Safari > Develop y usa el safaridriver incluido en macOS."
        }
        _ => "Instala Chrome, Chromium o Brave y deja su ejecutable disponible en PATH.",
    }
}

pub fn missing_driver_message(browser: &DetectedBrowser) -> String {
    format!(
        "Se ha detectado {} en '{}', pero falta {}.\n\n{}\n\nGuía de Blazer: https://github.com/FenixMotionSystems/blazer/blob/main/docs/guides/power-users/browser-drivers.md\nDocumentación oficial: {}\n\nLa instalación no se ejecuta automáticamente: confírmala tú y vuelve a abrir el navegador.",
        browser.display_name,
        browser
            .executable
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "una ubicación desconocida".into()),
        browser_driver_name(browser.id),
        browser_install_hint(browser.id),
        browser_driver_url(browser.id),
    )
}

/// The choice in force on this machine: the selector's memory first, then
/// the env var.
#[cfg(feature = "browser")]
pub fn select_browser(preference: Option<&str>) -> anyhow::Result<DetectedBrowser> {
    select_from(
        &detect_browsers(),
        preference.map(normalize_browser_id).as_deref(),
        selected_browser_preference().as_deref(),
    )
}

// ─── Profile directory (one per browser slot) ────────────────────────────────

/// The Chromium profile a browser slot launches into. One process carries
/// several sessions, and a profile is single-writer: two browsers started on
/// the same one fight over its `SingletonLock` and the second refuses to run.
pub fn new_profile_dir() -> std::path::PathBuf {
    blazer_common::machine_guard::unique_temp_path("blazer-browser-session")
}

/// Whether the `SingletonLock` at `lock` was left by a Chromium that is gone.
/// Chromium writes it as a symlink to `<host>-<pid>`; a lock whose process is
/// still alive belongs to a browser that is using the profile, and taking it
/// away leaves that browser running without the lock it believes it holds.
fn stale_profile_lock(lock: &std::path::Path) -> bool {
    let Ok(target) = std::fs::read_link(lock) else {
        // Not a symlink (another platform's shape) or unreadable: not ours to
        // judge, so it stays.
        return false;
    };
    let Some(pid) = target
        .to_str()
        .and_then(|text| text.rsplit('-').next())
        .and_then(|pid| pid.parse::<u32>().ok())
    else {
        return false;
    };
    !process_is_alive(pid)
}

#[cfg(target_os = "linux")]
fn process_is_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_is_alive(pid: u32) -> bool {
    // Signal 0 asks the kernel whether the process exists without touching it.
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(not(unix))]
fn process_is_alive(_pid: u32) -> bool {
    // Nothing portable to ask, and a live browser's lock is worse to lose than
    // a profile is to be blocked by: it stays.
    true
}

/// Get a profile ready to launch into: the directory exists, and a lock left
/// by a crashed Chromium is cleared away. Only a stale lock is touched.
pub fn prepare_profile_dir(dir: &std::path::Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let lock = dir.join("SingletonLock");
    if stale_profile_lock(&lock) {
        let _ = std::fs::remove_file(&lock);
    }
    Ok(())
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// One process carries several sessions; two browsers must not launch into
    /// the same Chromium profile, or the second refuses to start and the first
    /// loses the lock it is using.
    #[test]
    fn every_browser_slot_gets_its_own_profile() {
        let first = new_profile_dir();
        let second = new_profile_dir();
        assert_ne!(first, second);
        assert!(first.starts_with(std::env::temp_dir()));
    }

    /// Chromium writes `SingletonLock` as a symlink to `<host>-<pid>`. A lock
    /// whose browser is still running is not ours to remove, and the old code
    /// removed it from every session's browser.
    #[cfg(unix)]
    #[test]
    fn a_lock_of_a_live_browser_is_left_alone_and_a_dead_ones_is_cleared() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let lock = profile.join("SingletonLock");

        // Our own process is alive, so this lock belongs to a running browser.
        std::os::unix::fs::symlink(format!("host-{}", std::process::id()), &lock).unwrap();
        prepare_profile_dir(&profile).unwrap();
        assert!(
            std::fs::symlink_metadata(&lock).is_ok(),
            "a live browser's lock was taken away"
        );

        // A browser that is gone leaves its pid behind: that lock is stale.
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead_pid = child.id();
        child.wait().unwrap();
        std::fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(format!("host-{dead_pid}"), &lock).unwrap();
        prepare_profile_dir(&profile).unwrap();
        assert!(
            std::fs::symlink_metadata(&lock).is_err(),
            "a crashed browser's lock blocked the profile forever"
        );
    }

    #[test]
    fn browser_open_args_deserialize() {
        let args: BrowserOpenArgs = serde_json::from_str(r#"{}"#).unwrap();
        assert!(args.url.is_none());
        let args: BrowserOpenArgs =
            serde_json::from_str(r#"{"url":"https://example.com"}"#).unwrap();
        assert_eq!(args.url.as_deref(), Some("https://example.com"));
    }

    #[test]
    fn detected_bidi_browser_requires_its_driver() {
        let browser = DetectedBrowser {
            id: "firefox",
            display_name: "Firefox",
            protocol: BrowserProtocol::Bidi,
            executable: Some("/usr/bin/firefox".into()),
            driver: None,
        };
        assert!(!browser.usable());
        let message = missing_driver_message(&browser);
        assert!(message.contains("geckodriver"));
        assert!(message.contains("docs/guides/power-users/browser-drivers.md"));
        assert!(message.contains("no se ejecuta automáticamente"));
    }

    /// The install hint is what a person reads when the browser will not run,
    /// and the one link that helps points into this repository. A source check,
    /// like the others in `agent/mod.rs`: the link is a string in this file and
    /// there is nothing else to observe. It catches the two ways it rots —
    /// the owner left behind by the move, and a guide that was renamed.
    #[test]
    fn every_guide_link_in_the_install_hints_points_into_this_repo() {
        let source = include_str!("browser.rs");
        let link =
            regex::Regex::new(r#"https://github\.com/([^/\s]+)/([^/\s]+)/blob/([^/\s]+)/([^\s"\\]+)"#)
                .unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut seen = 0;
        for caps in link.captures_iter(source) {
            seen += 1;
            let (owner, repo, branch, path) = (&caps[1], &caps[2], &caps[3], &caps[4]);
            assert_eq!(
                owner, "FenixMotionSystems",
                "the project moved: the link still names {owner}, whose fork will not follow"
            );
            assert_eq!(repo, "blazer");
            assert_eq!(branch, "main", "the link has to name the branch it lives on");
            assert!(
                root.join(path).is_file(),
                "the guide the hint links to is gone: {path}"
            );
        }
        assert!(
            seen >= 2,
            "both install hints tell the person where to read"
        );
    }

    #[test]
    fn cdp_does_not_require_a_webdriver_binary() {
        let browser = DetectedBrowser {
            id: "chromium",
            display_name: "Chrome/Chromium",
            protocol: BrowserProtocol::Cdp,
            executable: Some("/usr/bin/chromium".into()),
            driver: None,
        };
        assert!(browser.usable());
    }

    /// Two installed rows for the selection tests: a Chromium the CDP path
    /// can drive right away, and a Firefox with its geckodriver, so choosing
    /// it is a choice and not a missing-driver report.
    fn selection_fixture() -> (DetectedBrowser, DetectedBrowser) {
        (
            DetectedBrowser {
                id: "chromium",
                display_name: "Chromium",
                protocol: BrowserProtocol::Cdp,
                executable: Some("/usr/bin/chromium".into()),
                driver: None,
            },
            DetectedBrowser {
                id: "firefox",
                display_name: "Firefox",
                protocol: BrowserProtocol::Bidi,
                executable: Some("/usr/bin/firefox".into()),
                driver: Some("/usr/bin/geckodriver".into()),
            },
        )
    }

    /// The selector's memory decides, even with several browsers installed,
    /// and it wins over the env var: a stale BLAZER_BROWSER from before the
    /// selector existed must not silently override the person's pick.
    #[test]
    fn the_remembered_choice_wins_and_env_var_comes_second() {
        let (chromium, firefox) = selection_fixture();
        let both = vec![chromium.clone(), firefox.clone()];
        assert_eq!(
            select_from(&both, Some("firefox"), Some("chromium"))
                .unwrap()
                .id,
            "firefox"
        );
        assert_eq!(
            select_from(&both, Some(" Chromium "), None)
                .map(|browser| browser.id)
                .unwrap_or_default(),
            "chromium",
            "the saved choice is normalized before matching"
        );
        assert_eq!(
            select_from(&both, None, Some("chromium")).unwrap().id,
            "chromium"
        );
    }

    /// A saved choice that no longer matches anything on the machine (the
    /// browser was uninstalled) is an error that says what is installed,
    /// not a silent fall back to another browser.
    #[test]
    fn a_stale_choice_is_an_error_not_a_fallback() {
        let (chromium, firefox) = selection_fixture();
        let both = vec![chromium, firefox];
        let error = select_from(&both, Some("edge"), None).unwrap_err().to_string();
        assert!(
            error.contains("edge") && error.contains("chromium") && error.contains("firefox"),
            "the error names the choice and the installed rows: {error}"
        );
    }

    /// One installed browser is used without asking, whatever transport it
    /// needs; one that cannot start yet explains the driver instead.
    #[test]
    fn a_single_browser_needs_no_choice() {
        let (chromium, firefox) = selection_fixture();
        assert_eq!(
            select_from(&[chromium.clone()], None, None).unwrap().id,
            "chromium"
        );
        assert_eq!(
            select_from(&[firefox.clone()], Some("firefox"), None)
                .unwrap()
                .id,
            "firefox"
        );
        // The same browser with its driver gone: the mismatch is explained
        // before a window is launched.
        let mut driverless = firefox;
        driverless.driver = None;
        let error = select_from(&[driverless], None, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("geckodriver"), "the driver is named: {error}");
    }

    /// Several browsers and no choice is not a default: the error points at
    /// the selector, and it is the same door on every surface.
    #[test]
    fn several_browsers_without_a_choice_ask_for_one() {
        let (chromium, firefox) = selection_fixture();
        let error = select_from(&[chromium, firefox], None, None)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("/tools browser choose"),
            "the TUI door is named: {error}"
        );
        assert!(
            error.contains("BLAZER_BROWSER"),
            "the env door is named: {error}"
        );
    }

    /// Nothing installed says so and keeps pointing at the guide.
    #[test]
    fn nothing_installed_names_the_guide() {
        let error = select_from(&[], None, None).unwrap_err().to_string();
        assert!(error.contains("browser-drivers.md"), "the guide: {error}");
    }

    #[cfg(feature = "browser")]
    #[test]
    fn render_or_spill_passes_short_and_spills_long() {
        // Fits → returned verbatim, no spill file.
        let short = "small output".to_string();
        assert_eq!(render_or_spill(short.clone(), 100, "content"), short);
        // 0 = unlimited → never spills.
        assert_eq!(render_or_spill("x".repeat(5000), 0, "content").len(), 5000);
        // Exceeds → preview + pointer to a real file that holds the FULL text.
        let big = "Z".repeat(5000);
        let out = render_or_spill(big.clone(), 100, "snapshot");
        assert!(out.contains("read_file"), "got: {out}");
        // Huge-file path: point the model at a subagent to grep it, not a linear read.
        assert!(
            out.contains("sub_agent"),
            "should suggest delegating huge files: {out}"
        );
        assert!(out.contains("5000 chars"), "should report the true total");
        // Extract the spill path and confirm it holds the whole output.
        let path = out
            .split("saved to ")
            .nth(1)
            .and_then(|s| s.split(" — read").next())
            .expect("spill path in message");
        let written = std::fs::read_to_string(path.trim()).expect("spill file exists");
        assert_eq!(written, big, "spill file must hold the FULL output");
        let _ = std::fs::remove_file(path.trim());
    }

    // Reported live 2026-07-01: browser_content dumped a whole page's stripped
    // text into the prompt with no cap, jumping a turn from ~4k to 46k+ tokens
    // (confirmed in llama.cpp's own prompt-eval logs). Fixed by capping with the
    // same convention as web_fetch (web.rs): default 10_000, clamp 512..100_000.
    #[test]
    fn browser_content_args_max_chars_defaults_and_parses() {
        let args: BrowserContentArgs = serde_json::from_str(r#"{}"#).unwrap();
        assert!(args.max_chars.is_none());
        let args: BrowserContentArgs = serde_json::from_str(r#"{"max_chars":2000}"#).unwrap();
        assert_eq!(args.max_chars, Some(2000));
    }

    // Same class of bug as browser_content: browser_console joined every
    // buffered message with no cap, and browser_snapshot ignored its args
    // entirely (no way to bound the accessibility tree's overall size, even
    // though individual node names were already truncated).
    #[test]
    fn browser_console_args_max_chars_defaults_and_parses() {
        let args: BrowserConsoleArgs = serde_json::from_str(r#"{}"#).unwrap();
        assert!(args.max_chars.is_none());
        let args: BrowserConsoleArgs = serde_json::from_str(r#"{"max_chars":3000}"#).unwrap();
        assert_eq!(args.max_chars, Some(3000));
    }

    #[test]
    fn browser_snapshot_args_max_chars_defaults_and_parses() {
        let args: BrowserSnapshotArgs = serde_json::from_str(r#"{}"#).unwrap();
        assert!(args.max_chars.is_none());
        let args: BrowserSnapshotArgs = serde_json::from_str(r#"{"max_chars":5000}"#).unwrap();
        assert_eq!(args.max_chars, Some(5000));
    }

    #[test]
    fn browser_resize_args_preset_overrides_custom() {
        let args: BrowserResizeArgs = serde_json::from_str(r#"{"preset":"mobile"}"#).unwrap();
        let (w, h) = resolve_viewport(&args);
        assert_eq!((w, h), (375, 667));

        let args: BrowserResizeArgs =
            serde_json::from_str(r#"{"width":1920,"height":1080}"#).unwrap();
        let (w, h) = resolve_viewport(&args);
        assert_eq!((w, h), (1920, 1080));

        let args: BrowserResizeArgs = serde_json::from_str(r#"{"preset":"tablet"}"#).unwrap();
        let (w, h) = resolve_viewport(&args);
        assert_eq!((w, h), (768, 1024));
    }
}

// ─── Full implementation (requires `browser` feature) ─────────────────────────

#[cfg(feature = "browser")]
pub mod session {
    use super::*;
    use chromiumoxide::browser::{Browser, BrowserConfig};
    use chromiumoxide::cdp::js_protocol::runtime::EventConsoleApiCalled;
    use futures::StreamExt;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[derive(Debug)]
    pub struct ConsoleMessage {
        pub level: String,
        pub text: String,
    }

    /// Pure decision: is there a URL worth retrying a reconnect against?
    /// Extracted out of BrowserSlotState::reconnect_url so it's unit-testable
    /// without constructing a real BrowserSession (needs a live browser).
    /// None means either a session is already active (nothing to do) or none
    /// was ever connect()-ed (a launch()-based session has no debug URL to
    /// retry — its Chrome process is what died, not just the CDP link).
    fn reconnect_url_decision<'a>(
        has_session: bool,
        last_connect_url: Option<&'a str>,
    ) -> Option<&'a str> {
        if has_session {
            None
        } else {
            last_connect_url
        }
    }

    #[cfg(test)]
    mod slot_state_tests {
        use super::*;

        #[test]
        fn no_reconnect_needed_when_session_active() {
            assert_eq!(
                reconnect_url_decision(true, Some("http://localhost:9222")),
                None
            );
        }

        #[test]
        fn reconnect_with_remembered_url_when_session_gone() {
            assert_eq!(
                reconnect_url_decision(false, Some("http://localhost:9222")),
                Some("http://localhost:9222")
            );
        }

        #[test]
        fn no_reconnect_possible_without_a_remembered_url() {
            // e.g. a launch()-based session — its Chrome process died, not just
            // the CDP link, so there's genuinely nothing to reconnect to.
            assert_eq!(reconnect_url_decision(false, None), None);
        }
    }

    pub struct BrowserSession {
        pub browser: Browser,
        pub page: chromiumoxide::Page,
        pub console_log: Arc<Mutex<Vec<ConsoleMessage>>>,
        pub closing: Arc<std::sync::atomic::AtomicBool>,
        /// True when attached to an existing Chrome (do NOT kill on drop).
        pub connected: bool,
        _handler_task: tokio::task::JoinHandle<()>,
        _console_task: tokio::task::JoinHandle<()>,
    }

    /// What every browser_* tool call shares: the session itself plus enough
    /// context (connect_url, injection_tx) to reconnect on-demand if the debug
    /// connection drops — in the CALLING tool's own async context, not a
    /// background task (chromiumoxide's Browser::connect() future isn't Send,
    /// so it can't be awaited inside a fresh tokio::spawn — tried and reverted
    /// 2026-07-01). The agent never sees a dropped-connection error for this:
    /// the first tool call after a drop transparently reconnects before doing
    /// what it was asked, same window/tab, no explicit action needed.
    #[derive(Default)]
    pub struct BrowserSlotState {
        pub session: Option<BrowserSession>,
        pub last_connect_url: Option<String>,
        pub injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
        /// The Chromium profile this slot launches into (see
        /// [`super::new_profile_dir`]): its own, kept for the life of the slot
        /// so a reopened browser finds its logins again.
        pub profile_dir: Option<std::path::PathBuf>,
    }

    impl BrowserSlotState {
        pub fn reconnect_url(&self) -> Option<&str> {
            reconnect_url_decision(self.session.is_some(), self.last_connect_url.as_deref())
        }

        /// The profile to launch into, chosen the first time it is asked for.
        pub fn profile_dir(&mut self) -> std::path::PathBuf {
            self.profile_dir
                .get_or_insert_with(super::new_profile_dir)
                .clone()
        }
    }

    impl BrowserSession {
        pub async fn launch(
            url: Option<&str>,
            injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
            session_slot: Arc<Mutex<BrowserSlotState>>,
            headless: bool,
            profile_dir: &std::path::Path,
        ) -> anyhow::Result<BrowserSession> {
            let chrome_path = find_chromium_binary().ok_or_else(|| {
                anyhow::anyhow!(
                    "Chromium/Chrome not found. Install chromium or google-chrome and ensure it is in PATH."
                )
            })?;

            // This slot's own profile: a lock left by a crashed Chromium is
            // cleared, one of a browser that is still running is not.
            super::prepare_profile_dir(profile_dir)?;
            let user_data_dir = profile_dir.to_path_buf();

            // Computed before chrome_path is moved into the builder below. Only
            // consumed under #[cfg(windows)], so allow it unused elsewhere.
            #[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
            let is_edge = {
                let path_str = chrome_path.to_string_lossy().to_lowercase();
                path_str.contains("msedge") || path_str.contains("edge")
            };

            let mut builder = BrowserConfig::builder()
                .chrome_executable(chrome_path)
                .user_data_dir(&user_data_dir);
            // Headed by default (visible window); headless on request (no window).
            if !headless {
                builder = builder.with_head().arg("--start-minimized");
            }

            #[cfg(target_os = "windows")]
            {
                if is_edge {
                    builder = builder
                        .arg("--disable-features=msStartupBoost")
                        .arg("--no-first-run")
                        .arg("--disable-background-networking");
                }
                builder = builder.arg("--disable-gpu");
            }

            let config = builder
                .build()
                .map_err(|e| anyhow::anyhow!("Failed to build browser config: {}", e))?;

            let (browser, mut handler) = Browser::launch(config).await?;

            let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let closing_clone = Arc::clone(&closing);

            // Drive CDP handler and detect browser close
            let handler_task = tokio::spawn(async move {
                while handler.next().await.is_some() {}
                // Handler ended → browser disconnected. No connect_url on record
                // for a launch()-based session (it's blazer's own child process
                // that died, not just a debug socket) — nothing to reconnect to,
                // so this just clears the session and tells the agent, same as
                // before.
                if !closing_clone.load(Ordering::Relaxed) {
                    // Not a voluntary close by browser_close tool
                    let mut slot = session_slot.lock().await;
                    let had_session = slot.session.take().is_some();
                    drop(slot);
                    if had_session {
                        if let Some(tx) = injection_tx {
                            // Same overclaim as the connect() path above: the CDP handler
                            // stream ending doesn't prove the user closed anything — a
                            // crashed renderer or a dropped debug socket looks identical.
                            let _ = tx.send(
                                "[Browser] Lost the debug connection to the browser (this can happen after heavy page activity, not just from the window closing). Use browser_open to start a new session if needed."
                                    .to_string(),
                            );
                        }
                    }
                }
            });

            let navigate_url = url.unwrap_or("about:blank");
            let page = browser.new_page(navigate_url).await?;

            let console_log: Arc<Mutex<Vec<ConsoleMessage>>> = Arc::new(Mutex::new(Vec::new()));
            let console_log_clone = Arc::clone(&console_log);

            // Subscribe to console events
            let console_task = {
                let mut events: futures::stream::BoxStream<'static, Arc<EventConsoleApiCalled>> =
                    page.event_listener::<EventConsoleApiCalled>()
                        .await
                        .map_err(|e| anyhow::anyhow!("Console subscription failed: {}", e))?
                        .boxed();
                tokio::spawn(async move {
                    while let Some(event) = events.next().await {
                        let level = format!("{:?}", event.r#type).to_lowercase();
                        let text = event
                            .args
                            .iter()
                            .filter_map(|a| a.value.as_ref())
                            .map(|v: &serde_json::Value| v.to_string())
                            .collect::<Vec<_>>()
                            .join(" ");
                        console_log_clone
                            .lock()
                            .await
                            .push(ConsoleMessage { level, text });
                    }
                })
            };

            Ok(BrowserSession {
                browser,
                page,
                console_log,
                closing,
                connected: false,
                _handler_task: handler_task,
                _console_task: console_task,
            })
        }

        /// Connect to an existing Chrome instance via its remote-debugging URL.
        /// Does NOT launch a new browser — attaches to the user's running Chrome.
        pub async fn connect(
            connect_url: &str,
            injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
            session_slot: Arc<Mutex<BrowserSlotState>>,
        ) -> anyhow::Result<BrowserSession> {
            let (browser, mut handler) = Browser::connect(connect_url).await?;

            let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let closing_clone = Arc::clone(&closing);

            // Drive CDP handler and detect browser close
            let handler_task = tokio::spawn(async move {
                while handler.next().await.is_some() {}
                // Handler ended → the debug connection dropped. Not proof the
                // window closed (a local network hiccup or a page under heavy
                // anti-automation pressure — e.g. a reCAPTCHA challenge — can
                // drop it too, reported live with the window still visibly open
                // in the foreground).
                //
                // Only clear `session` here, NOT `last_connect_url`/`injection_tx`
                // — those are exactly what ensure_connected() needs to silently
                // reconnect on the next tool call. Tried reconnecting right here
                // instead (2026-07-01) — blocked by a real architectural
                // constraint, not a typo: chromiumoxide's Browser::connect()
                // future isn't Send, so it can't be awaited inside a freshly
                // tokio::spawn'd task (only works from a normal, non-spawned
                // async context — which is exactly what a tool call already is).
                if !closing_clone.load(Ordering::Relaxed) {
                    let mut slot = session_slot.lock().await;
                    let had_session = slot.session.take().is_some();
                    drop(slot);
                    if had_session {
                        if let Some(tx) = &injection_tx {
                            let _ = tx.send(
                                "[Browser] Lost the debug connection to the browser (the window may still be open — this can happen after heavy page activity, not just from closing it). Will reconnect automatically on the next browser action."
                                    .to_string(),
                            );
                        }
                    }
                }
            });

            // Use an existing page or create a new one
            let page = {
                let pages = browser.pages().await?;
                if let Some(p) = pages.into_iter().next() {
                    p
                } else {
                    browser.new_page("about:blank").await?
                }
            };

            let console_log: Arc<Mutex<Vec<ConsoleMessage>>> = Arc::new(Mutex::new(Vec::new()));
            let console_log_clone = Arc::clone(&console_log);

            // Subscribe to console events
            let console_task = {
                let mut events: futures::stream::BoxStream<'static, Arc<EventConsoleApiCalled>> =
                    page.event_listener::<EventConsoleApiCalled>()
                        .await
                        .map_err(|e| anyhow::anyhow!("Console subscription failed: {}", e))?
                        .boxed();
                tokio::spawn(async move {
                    while let Some(event) = events.next().await {
                        let level = format!("{:?}", event.r#type).to_lowercase();
                        let text = event
                            .args
                            .iter()
                            .filter_map(|a| a.value.as_ref())
                            .map(|v: &serde_json::Value| v.to_string())
                            .collect::<Vec<_>>()
                            .join(" ");
                        console_log_clone
                            .lock()
                            .await
                            .push(ConsoleMessage { level, text });
                    }
                })
            };

            Ok(BrowserSession {
                browser,
                page,
                console_log,
                closing,
                connected: true,
                _handler_task: handler_task,
                _console_task: console_task,
            })
        }
    }

    impl Drop for BrowserSession {
        fn drop(&mut self) {
            self.closing.store(true, Ordering::Relaxed);
            // Only kill the child process if we launched it ourselves.
            // When connected to an existing Chrome, the user owns the process —
            // killing it on drop would shut down their browser session.
            if !self.connected {
                if let Some(child) = self.browser.get_mut_child() {
                    let _ = child.kill();
                }
            }
        }
    }

    /// Called at the top of every browser_* tool before it touches the session.
    /// If one's already active, does nothing. If it dropped but a connect_url
    /// was remembered, silently reconnects (same window/tab) before returning —
    /// the calling tool then proceeds with whatever it was asked to do, no
    /// error surfaced to the agent for the drop itself. Only errors when
    /// there's truly nothing to reconnect to, or the reconnect attempt itself
    /// fails (e.g. the window really is gone).
    pub async fn ensure_connected(slot_arc: &Arc<Mutex<BrowserSlotState>>) -> anyhow::Result<()> {
        let (connect_url, injection_tx) = {
            let slot = slot_arc.lock().await;
            match slot.reconnect_url() {
                None if slot.session.is_some() => return Ok(()),
                None => return Err(anyhow::anyhow!("No browser open. Use browser_open first.")),
                Some(url) => (url.to_string(), slot.injection_tx.clone()),
            }
        };

        let new_session =
            BrowserSession::connect(&connect_url, injection_tx.clone(), Arc::clone(slot_arc))
                .await
                .map_err(|e| {
                    anyhow::anyhow!(
                        "Lost the debug connection and reconnecting also failed ({e}). \
                         Use browser_open to start a new session."
                    )
                })?;

        let mut slot = slot_arc.lock().await;
        slot.session = Some(new_session);
        drop(slot);
        if let Some(tx) = &injection_tx {
            let _ = tx.send(
                "[Browser] Reconnected automatically after a dropped debug connection — continuing with the same window."
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// Prefix of the pointer appended when a browser tool spills its full output.
/// The uuid inside changes on every call, so the repeat guard drops the line:
/// it names a file, it is not part of the answer.
pub(crate) const SPILL_FOOTER_PREFIX: &str = "[Output truncated to ";

/// Whether this line is the browser's spill pointer rather than result text.
pub(crate) fn is_output_footer(line: &str) -> bool {
    line.trim_start().starts_with(SPILL_FOOTER_PREFIX)
}

/// Return `text` inline if it fits `max_chars`; otherwise spill the FULL output
/// to a temp file and return a bounded preview + a pointer, so the model reads
/// the rest incrementally with read_file instead of a huge dump at once (the
/// "20k tokens de golpe" the user hit). Browser tools are CLIENT-side, so
/// read_file reaches this local path — no sandbox indirection. `max_chars == 0`
/// means unlimited, so nothing is spilled.
#[cfg(feature = "browser")]
fn render_or_spill(text: String, max_chars: usize, label: &str) -> String {
    if max_chars == 0 {
        return text;
    }
    let total = text.chars().count();
    if total <= max_chars {
        return text;
    }
    let dir = super::bash::blazer_tmp_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!(
        "blazer-browser-{}-{}.txt",
        label,
        uuid::Uuid::new_v4()
    ));
    if std::fs::write(&path, text.as_bytes()).is_ok() {
        let head = super::web::truncate_chars(text, max_chars);
        format!(
            "{head}\n\n{SPILL_FOOTER_PREFIX}{max_chars} of {total} chars. FULL output saved to {} — read a window with read_file (offset/limit), or for a very large file hand the path to a sub_agent (type=explore) to grep/extract just what you need instead of reading it all yourself.]",
            path.display()
        )
    } else {
        super::web::truncate_chars(text, max_chars)
    }
}

#[cfg(feature = "browser")]
pub async fn browser_open(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
    injection_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    preference: Option<&str>,
) -> anyhow::Result<String> {
    let profile_dir = {
        let mut slot = session_arc.lock().await;
        if slot.session.is_some() {
            return Err(anyhow::anyhow!(
                "Browser already open. Use browser_close first or navigate with browser_navigate."
            ));
        }
        slot.profile_dir()
    };
    let args: BrowserOpenArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_open args: {}", e))?;

    // `connect_url` is explicitly a Chrome/CDP URL supplied by the user. For a
    // new browser, resolve the user's environment preference or autodetect a
    // single usable browser before launching anything. The model never selects
    // a protocol through tool arguments.
    if args.connect_url.is_none() {
        let selected = select_browser(preference)?;
        if selected.protocol == BrowserProtocol::Bidi {
            return Err(anyhow::anyhow!(
                "Se ha seleccionado {} con {} y su driver está disponible, pero esta sesión solo puede abrir actualmente navegadores CDP. La detección y la guía BiDi están activas; configura BLAZER_BROWSER=chromium o habilita el backend BiDi antes de reintentarlo.",
                selected.display_name,
                browser_driver_name(selected.id),
            ));
        }
    }

    let sess = if let Some(ref connect_url) = args.connect_url {
        // Connect to an existing Chrome instance
        session::BrowserSession::connect(
            connect_url,
            injection_tx.clone(),
            Arc::clone(&session_arc),
        )
        .await?
    } else {
        // Launch a new browser instance
        session::BrowserSession::launch(
            args.url.as_deref(),
            injection_tx.clone(),
            Arc::clone(&session_arc),
            args.headless.unwrap_or(false),
            &profile_dir,
        )
        .await?
    };

    let title = sess.page.get_title().await?.unwrap_or_default();
    let url = sess.page.url().await?.unwrap_or_default();
    let mode = if args.connect_url.is_some() {
        "Connected to"
    } else {
        "Opened"
    };
    let mut slot = session_arc.lock().await;
    slot.session = Some(sess);
    // Remembered so ensure_connected() can silently reconnect later — only
    // for connect_url sessions: a launch()-based session's Chrome process
    // dying means there's nothing at that URL to reconnect to (there IS no
    // URL; launch() never had one).
    slot.last_connect_url = args.connect_url.clone();
    slot.injection_tx = injection_tx;
    drop(slot);
    Ok(format!("{} browser.\nTitle: {}\nURL: {}", mode, title, url))
}

#[cfg(feature = "browser")]
pub async fn browser_navigate(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserNavigateArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_navigate args: {}", e))?;

    sess.page.goto(&args.url).await?;
    let title = sess.page.get_title().await?.unwrap_or_default();
    let url = sess.page.url().await?.unwrap_or_default();
    Ok(format!("Navigated.\nTitle: {}\nURL: {}", title, url))
}

/// Write a capture under Blazer's tmp dir, downscaled to the vision pixel
/// budget, and return the `path:`/`mime_type:`/`size_bytes:` block the agent
/// loop lifts into an image attachment. Shared by `browser_screenshot` and
/// `web_fetch(render: true)` so a capture reaches the model the same way
/// whichever tool took it.
#[cfg(feature = "browser")]
async fn save_capture_for_model(
    bytes: &[u8],
    prefix: &str,
) -> anyhow::Result<(std::path::PathBuf, usize, Option<(u32, u32)>)> {
    // Cap to the vision pixel budget (PNG keeps text crisp). The model downsamples
    // to its max_pixels anyway, so shipping more is wasted bytes. See screenshot_util.
    let (image_bytes, dimensions) = match super::screenshot_util::downscale_to_pixel_budget(
        bytes,
        super::screenshot_util::MAX_SCREENSHOT_PIXELS,
    ) {
        Ok((png, width, height)) => (png, Some((width, height))),
        Err(_) => (bytes.to_vec(), None),
    };
    let size_bytes = image_bytes.len();
    let dir = super::bash::blazer_tmp_dir();
    let _ = tokio::fs::create_dir_all(&dir).await;
    let path = dir.join(format!("{prefix}-{}.png", uuid::Uuid::new_v4()));
    tokio::fs::write(&path, &image_bytes).await?;
    Ok((path, size_bytes, dimensions))
}

/// The `path:`-first block that makes the capture an image attachment instead
/// of a wall of base64 text.
#[cfg(feature = "browser")]
fn capture_block(
    path: &std::path::Path,
    size_bytes: usize,
    dimensions: Option<(u32, u32)>,
) -> String {
    let mut out = format!(
        "path: {}\nmime_type: image/png\nsize_bytes: {}",
        path.display(),
        size_bytes
    );
    if let Some((width, height)) = dimensions {
        out.push_str(&format!("\ndimensions: {}x{}", width, height));
    }
    out
}

#[cfg(feature = "browser")]
pub async fn browser_screenshot(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserScreenshotArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_screenshot args: {}", e))?;

    let bytes = if let Some(selector) = &args.selector {
        let el = sess
            .page
            .find_element(selector)
            .await
            .map_err(|_| anyhow::anyhow!("Element not found: {}", selector))?;
        el.screenshot(CaptureScreenshotFormat::Png).await?
    } else {
        let params = ScreenshotParams::builder()
            .format(CaptureScreenshotFormat::Png)
            .full_page(args.full_page.unwrap_or(false))
            .build();
        sess.page.screenshot(params).await?
    };

    let (path, size_bytes, dimensions) =
        save_capture_for_model(&bytes, "blazer-browser-screenshot").await?;
    let mut out = capture_block(&path, size_bytes, dimensions);
    out.push_str("\nImage captured. Use the path above for preview or vision.");
    Ok(out)
}

#[cfg(feature = "browser")]
pub async fn browser_click(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    use chromiumoxide::layout::Point;
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserClickArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_click args: {}", e))?;

    if let Some(selector) = &args.selector {
        sess.page
            .find_element(selector)
            .await
            .map_err(|_| anyhow::anyhow!("Element not found: {}", selector))?
            .click()
            .await?;
        return Ok(format!("Clicked element: {}", selector));
    }

    let x = args.x.unwrap_or(0) as f64;
    let y = args.y.unwrap_or(0) as f64;
    sess.page.click(Point::new(x, y)).await?;
    Ok(format!("Clicked at ({}, {})", x, y))
}

#[cfg(feature = "browser")]
pub async fn browser_type(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserTypeArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_type args: {}", e))?;

    let el = if let Some(selector) = &args.selector {
        sess.page.find_element(selector).await
    } else {
        sess.page.find_element(":focus").await
    }
    .map_err(|_| {
        anyhow::anyhow!(
            "Target element not found (no selector specified and no element currently focused)."
        )
    })?;

    el.type_str(&args.text).await?;

    Ok(format!("Typed {} chars", args.text.len()))
}

#[cfg(feature = "browser")]
pub async fn browser_evaluate(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserEvaluateArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_evaluate args: {}", e))?;

    let result = sess.page.evaluate(args.script.as_str()).await?;
    let value = result.value().cloned().unwrap_or(serde_json::Value::Null);
    Ok(serde_json::to_string_pretty(&value).unwrap_or_else(|_| "null".to_string()))
}

#[cfg(feature = "browser")]
pub async fn browser_content(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserContentArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_content args: {}", e))?;
    // Same cap+default convention as web_fetch (web.rs) — an uncapped page dump
    // was observed live blowing a single turn from ~4k to 46k+ prompt tokens on
    // an ordinary page, because raw HTML/stripped text has no natural size limit.
    let max_chars = args.max_chars.unwrap_or(10_000).clamp(512, 100_000);

    let html = sess.page.content().await?;
    if args.format.as_deref() == Some("html") {
        return Ok(render_or_spill(html, max_chars, "content"));
    }
    // Strip tags for text format
    let text = html
        .replace("<script", "\n<script")
        .replace("</script>", "</script>\n")
        .replace("<style", "\n<style")
        .replace("</style>", "</style>\n");
    let stripped = regex::Regex::new(r"<[^>]+>")
        .map(|re| re.replace_all(&text, "").to_string())
        .unwrap_or(text);
    let collapsed = stripped
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    Ok(render_or_spill(collapsed, max_chars, "content"))
}

#[cfg(feature = "browser")]
pub async fn browser_resize(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserResizeArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_resize args: {}", e))?;

    let (w, h) = resolve_viewport(&args);
    let is_mobile = args.preset.as_deref() == Some("mobile");
    let dsf = if is_mobile { 2.0 } else { 1.0 };

    sess.page
        .execute(
            SetDeviceMetricsOverrideParams::builder()
                .width(w as i64)
                .height(h as i64)
                .device_scale_factor(dsf)
                .mobile(is_mobile)
                .build()
                .unwrap(),
        )
        .await?;

    // Enable touch emulation for mobile presets
    if is_mobile {
        use chromiumoxide::cdp::browser_protocol::emulation::SetTouchEmulationEnabledParams;
        sess.page
            .execute(
                SetTouchEmulationEnabledParams::builder()
                    .enabled(true)
                    .max_touch_points(5)
                    .build()
                    .unwrap(),
            )
            .await?;
    }

    Ok(format!(
        "Viewport set to {}×{} (mobile={}, dsf={})",
        w, h, is_mobile, dsf
    ))
}

#[cfg(feature = "browser")]
pub async fn browser_console(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserConsoleArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_console args: {}", e))?;
    // Same cap+default convention as web_fetch/browser_content — a chatty page
    // (e.g. a dev build with verbose logging) can accumulate thousands of
    // console lines with nothing else bounding this output.
    let max_chars = args.max_chars.unwrap_or(10_000).clamp(512, 100_000);

    let level_filter = args.level.as_deref().unwrap_or("all");
    let log = sess.console_log.lock().await;
    let messages: Vec<String> = log
        .iter()
        .filter(|m| level_filter == "all" || m.level == level_filter)
        .map(|m| format!("[{}] {}", m.level, m.text))
        .collect();

    if messages.is_empty() {
        Ok("No console messages.".to_string())
    } else {
        Ok(render_or_spill(messages.join("\n"), max_chars, "console"))
    }
}

#[cfg(feature = "browser")]
pub async fn browser_close(
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let mut slot = session_arc.lock().await;
    let mut sess = slot.session.take().unwrap(); // ensure_connected guarantees Some or returns Err
                                                 // Set closing flag before drop so handler task doesn't inject "user closed" message
    sess.closing.store(true, Ordering::Relaxed);
    sess.browser.close().await?;
    drop(sess);
    Ok("Browser closed.".to_string())
}

// ─── Accessibility tree snapshot ──────────────────────────────────────────────

#[cfg(feature = "browser")]
pub async fn browser_snapshot(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    use chromiumoxide::cdp::browser_protocol::accessibility::GetFullAxTreeParams;

    let args: BrowserSnapshotArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_snapshot args: {}", e))?;
    // Same cap+default convention as browser_content/browser_console — a complex
    // modern page's full accessibility tree can run to thousands of nodes; each
    // node's own name is already truncated to 80 chars (extract_text below), but
    // nothing bounded the tree's OVERALL size.
    let max_chars = args.max_chars.unwrap_or(10_000).clamp(512, 100_000);

    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err

    let resp = sess
        .page
        .execute(GetFullAxTreeParams::builder().build())
        .await?;

    let nodes = &resp.result.nodes;

    // Build a child map: parent_id -> list of child node_ids
    let mut children_map: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut node_map: std::collections::HashMap<
        String,
        &chromiumoxide::cdp::browser_protocol::accessibility::AxNode,
    > = std::collections::HashMap::new();
    for node in nodes {
        node_map.insert(node.node_id.inner().clone(), node);
        if let Some(ref parent_id) = node.parent_id {
            children_map
                .entry(parent_id.inner().clone())
                .or_default()
                .push(node.node_id.inner().clone());
        }
    }

    fn extract_text(
        ax_val: Option<&chromiumoxide::cdp::browser_protocol::accessibility::AxValue>,
    ) -> String {
        ax_val
            .and_then(|v| v.value.as_ref())
            .map(|v| {
                let s = v.to_string();
                // Strip surrounding quotes if present
                let s = s.trim_matches('"');
                // Truncate long names
                if s.len() > 80 {
                    format!("{}…", crate::char_safe_prefix(s, 79))
                } else {
                    s.to_string()
                }
            })
            .unwrap_or_default()
    }

    fn render_tree(
        node_id: &str,
        node_map: &std::collections::HashMap<
            String,
            &chromiumoxide::cdp::browser_protocol::accessibility::AxNode,
        >,
        children_map: &std::collections::HashMap<String, Vec<String>>,
        depth: usize,
        output: &mut String,
    ) {
        if let Some(node) = node_map.get(node_id) {
            if node.ignored {
                return;
            }
            let indent = "  ".repeat(depth);
            let role = extract_text(node.role.as_ref());
            let name = extract_text(node.name.as_ref());
            let backend_id = node.backend_dom_node_id.map(|id| *id.inner()).unwrap_or(0);

            if name.is_empty() {
                output.push_str(&format!("{}[ref={}] {}\n", indent, backend_id, role));
            } else {
                output.push_str(&format!(
                    "{}[ref={}] {} \"{}\"\n",
                    indent, backend_id, role, name
                ));
            }

            if let Some(child_ids) = children_map.get(node_id) {
                for child_id in child_ids {
                    render_tree(child_id, node_map, children_map, depth + 1, output);
                }
            }
        }
    }

    // Find root nodes (no parent)
    let mut roots: Vec<String> = nodes
        .iter()
        .filter(|n| n.parent_id.is_none() && !n.ignored)
        .map(|n| n.node_id.inner().clone())
        .collect();
    // If all nodes have parents (shouldn't happen), just start from first non-ignored
    if roots.is_empty() {
        if let Some(first) = nodes.iter().find(|n| !n.ignored) {
            roots.push(first.node_id.inner().clone());
        }
    }

    let mut output = String::with_capacity(4096);
    for root in &roots {
        render_tree(root, &node_map, &children_map, 0, &mut output);
    }

    if output.is_empty() {
        Ok("Accessibility tree is empty.".to_string())
    } else {
        Ok(render_or_spill(output, max_chars, "snapshot"))
    }
}

// ─── Click by accessibility ref ──────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BrowserClickAxArgs {
    #[serde(rename = "ref")]
    pub ref_id: i64,
}

#[cfg(feature = "browser")]
pub async fn browser_click_ax(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    use chromiumoxide::cdp::browser_protocol::dom::BackendNodeId;
    use chromiumoxide::cdp::browser_protocol::dom::ResolveNodeParams;
    use chromiumoxide::cdp::js_protocol::runtime::CallFunctionOnParams;

    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserClickAxArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_click_ax args: {}", e))?;

    // Resolve backend_dom_node_id → RemoteObject
    let resolve_resp = sess
        .page
        .execute(
            ResolveNodeParams::builder()
                .backend_node_id(BackendNodeId::new(args.ref_id))
                .build(),
        )
        .await?;

    let object_id = resolve_resp
        .result
        .object
        .object_id
        .ok_or_else(|| anyhow::anyhow!("Could not resolve element ref={}", args.ref_id))?;

    // Click via JS .click()
    sess.page
        .execute(
            CallFunctionOnParams::builder()
                .function_declaration("function() { this.click(); }".to_string())
                .object_id(object_id)
                .build()
                .map_err(|e| anyhow::anyhow!("Failed to build call: {}", e))?,
        )
        .await?;

    Ok(format!("Clicked element ref={}", args.ref_id))
}

// ─── Wait for condition ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BrowserWaitForArgs {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub navigation: Option<bool>,
    #[serde(default)]
    pub network_idle: Option<bool>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[cfg(feature = "browser")]
pub async fn browser_wait_for(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserWaitForArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_wait_for args: {}", e))?;

    let timeout = args.timeout_ms.unwrap_or(30_000);
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout);

    if args.navigation.unwrap_or(false) {
        // Wait for navigation
        tokio::time::timeout_at(deadline, sess.page.wait_for_navigation())
            .await
            .map_err(|_| anyhow::anyhow!("Timed out waiting for navigation"))??;
        return Ok("Navigation completed.".to_string());
    }

    if let Some(selector) = &args.selector {
        // Poll for selector presence using evaluate
        let js = format!(
            r#"(function() {{
                return new Promise(function(resolve, reject) {{
                    var found = document.querySelector('{}');
                    if (found) {{ resolve(true); return; }}
                    var observer = new MutationObserver(function() {{
                        if (document.querySelector('{}')) {{
                            observer.disconnect();
                            resolve(true);
                        }}
                    }});
                    observer.observe(document.body, {{ childList: true, subtree: true }});
                    setTimeout(function() {{ observer.disconnect(); reject(new Error('timeout')); }}, {});
                }});
            }})()"#,
            selector.replace('\'', "\\'"),
            selector.replace('\'', "\\'"),
            timeout
        );
        let result = tokio::time::timeout_at(deadline, sess.page.evaluate(js.as_str())).await;
        match result {
            Ok(Ok(_)) => return Ok(format!("Selector '{}' found.", selector)),
            Ok(Err(e)) => return Err(anyhow::anyhow!("Wait for selector failed: {}", e)),
            Err(_) => {
                return Err(anyhow::anyhow!(
                    "Timed out waiting for selector '{}'",
                    selector
                ))
            }
        }
    }

    if args.network_idle.unwrap_or(false) {
        // Simple network idle: wait for a short period with no activity
        // We'll use a JS-based approach: wait until fetch/XHR count drops to zero
        let js = r#"(function() {
            return new Promise(function(resolve) {
                var check = function() {
                    if (window.__pendingRequests === undefined || window.__pendingRequests === 0) {
                        resolve(true);
                    } else {
                        setTimeout(check, 100);
                    }
                };
                setTimeout(check, 500);
            });
        })()"#;
        let _ = tokio::time::timeout_at(deadline, sess.page.evaluate(js)).await;
        return Ok("Network idle (approximate).".to_string());
    }

    Err(anyhow::anyhow!(
        "No wait condition specified. Use selector, navigation, or network_idle."
    ))
}

// ─── Network inspection ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct BrowserNetworkArgs {
    #[serde(default)]
    pub filter: Option<String>,
}

#[cfg(feature = "browser")]
pub async fn browser_network(
    args: serde_json::Value,
    session_arc: Arc<tokio::sync::Mutex<session::BrowserSlotState>>,
) -> anyhow::Result<String> {
    session::ensure_connected(&session_arc).await?;
    let slot = session_arc.lock().await;
    let sess = slot.session.as_ref().unwrap(); // ensure_connected guarantees Some or returns Err
    let args: BrowserNetworkArgs = serde_json::from_value(args)
        .map_err(|e| anyhow::anyhow!("Bad browser_network args: {}", e))?;

    let filter = args.filter.as_deref().unwrap_or("");

    // Use JS to get performance entries (network requests)
    let js = r#"(function() {
        var entries = performance.getEntriesByType('resource');
        return JSON.stringify(entries.map(function(e) {
            return {
                name: e.name,
                initiatorType: e.initiatorType,
                duration: Math.round(e.duration),
                transferSize: e.transferSize || 0
            };
        }));
    })()"#;

    let result = sess.page.evaluate(js).await?;
    let value = result.value().cloned().unwrap_or(serde_json::Value::Null);

    if let Some(arr) = value.as_array() {
        let mut lines: Vec<String> = Vec::new();
        for entry in arr {
            let url = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let init_type = entry
                .get("initiatorType")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let duration = entry
                .get("duration")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as u64;
            let size = entry
                .get("transferSize")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as u64;

            if !filter.is_empty() && !url.contains(filter) {
                continue;
            }

            lines.push(format!(
                "[{}] {} ({}ms, {}b)",
                init_type, url, duration, size
            ));
        }

        if lines.is_empty() {
            Ok("No network requests match filter.".to_string())
        } else {
            Ok(lines.join("\n"))
        }
    } else {
        Ok("No network data available.".to_string())
    }
}

// ─── Rendered pages for `web_fetch(render: true)` ────────────────────────────
//
// A page painted by scripts (an SPA, X, a dashboard) comes back as an empty
// shell from a plain HTTP fetch: the HTML has a title and a `<noscript>` line,
// and the content arrives later. This is the fix: the same CDP backend the
// browser_* tools use, headless, on its own throwaway profile — no session,
// because a render must never depend on the person being logged in.

/// One page as a browser sees it.
///
/// `text` is the final DOM's visible text (after the scripts ran and after the
/// scroll), `password_field` says a visible password box was on the page (one
/// of the signals [`super::web::asks_to_sign_in`] weighs), and `screenshot`
/// carries the `path:`-first block the agent loop lifts into an image
/// attachment — the same shape `browser_screenshot` returns, so vision models
/// get the page and text-only models get the path.
pub struct RenderedPage {
    pub requested_url: String,
    pub final_url: String,
    pub title: Option<String>,
    pub text: String,
    pub password_field: bool,
    pub screenshot: Option<String>,
}

/// How long a page may take to calm down after load before we read it anyway.
#[cfg(feature = "browser")]
const RENDER_CALM_CAP_MS: u64 = 8_000;
/// Space between two samples of the page's own activity.
#[cfg(feature = "browser")]
const RENDER_SAMPLE_MS: u64 = 200;
/// Let a script paint once before the first sample, even on a quiet page.
#[cfg(feature = "browser")]
const RENDER_FIRST_FRAME_MS: u64 = 250;
/// How many calm samples in a row mean "the network settled".
#[cfg(feature = "browser")]
const RENDER_CALM_SAMPLES: u32 = 2;
/// A page this much taller than the viewport gets scrolled through.
#[cfg(feature = "browser")]
const RENDER_SCROLL_SLACK_PX: u64 = 200;
/// Steps of the scroll pass; lazy images and infinite lists need a few.
#[cfg(feature = "browser")]
const RENDER_SCROLL_MAX_STEPS: usize = 12;
/// The viewport a render reads at: the desktop layout a person would get, and a
/// capture wide enough to be worth showing to a vision model.
#[cfg(feature = "browser")]
const RENDER_VIEWPORT_WIDTH: u32 = 1280;
#[cfg(feature = "browser")]
const RENDER_VIEWPORT_HEIGHT: u32 = 800;

/// `readyState`, finished resource loads and visible-text length: three numbers
/// that all stop moving when a page is done painting. Read as JSON because CDP
/// only hands back a scalar by value.
#[cfg(feature = "browser")]
const SETTLE_PROBE_JS: &str = r#"(function () {
    var entries = [];
    try { entries = performance.getEntriesByType('resource'); } catch (e) { entries = []; }
    var body = document.body || document.documentElement;
    return JSON.stringify({
        state: document.readyState,
        resources: entries.length,
        chars: body ? body.innerText.length : 0
    });
})()"#;

#[cfg(feature = "browser")]
const VISIBLE_TEXT_JS: &str = r#"(function () {
    var body = document.body || document.documentElement;
    return body ? body.innerText.substring(0, 400000) : '';
})()"#;

#[cfg(feature = "browser")]
const PASSWORD_FIELD_JS: &str = r#"(function () {
    var fields = document.querySelectorAll('input[type="password"]');
    for (var i = 0; i < fields.length; i++) {
        var box = fields[i].getBoundingClientRect();
        if (box.width > 0 && box.height > 0) { return true; }
    }
    return false;
})()"#;

#[cfg(feature = "browser")]
const SCROLL_PROBE_JS: &str = r#"(function () {
    var body = document.body || document.documentElement;
    return JSON.stringify({
        height: body ? body.scrollHeight : 0,
        viewport: window.innerHeight,
        y: window.scrollY
    });
})()"#;

/// One sample of a page's own activity.
#[cfg(feature = "browser")]
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct SettleProbe {
    #[serde(default)]
    state: String,
    #[serde(default)]
    resources: u64,
    #[serde(default)]
    chars: u64,
}

#[cfg(feature = "browser")]
#[derive(Debug, Clone, Copy, serde::Deserialize)]
struct ScrollProbe {
    #[serde(default)]
    height: u64,
    #[serde(default)]
    viewport: u64,
    #[serde(default)]
    y: f64,
}

/// Evaluate a JS snippet that returns a JSON string and deserialize it.
#[cfg(feature = "browser")]
async fn evaluate_json<T: serde::de::DeserializeOwned>(
    page: &chromiumoxide::Page,
    js: &str,
) -> anyhow::Result<T> {
    let result = page.evaluate(js).await?;
    let raw = match result.value() {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => return Err(anyhow::anyhow!("the page answered nothing")),
    };
    Ok(serde_json::from_str(&raw)?)
}

/// Waits for the page's own activity to stop moving: `readyState` complete and
/// the same resource count and text length for [`RENDER_CALM_SAMPLES`] samples
/// in a row. Capped by [`RENDER_CALM_CAP_MS`], because a page with a poller or a
/// live counter never goes quiet and that is not a reason to fail a fetch.
#[cfg(feature = "browser")]
async fn wait_for_calm(page: &chromiumoxide::Page) -> bool {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(RENDER_CALM_CAP_MS);
    tokio::time::sleep(tokio::time::Duration::from_millis(RENDER_FIRST_FRAME_MS)).await;
    let mut previous: Option<SettleProbe> = None;
    let mut calm = 0;
    while tokio::time::Instant::now() < deadline {
        let Ok(probe) = evaluate_json::<SettleProbe>(page, SETTLE_PROBE_JS).await else {
            return false;
        };
        if probe.state == "complete" && previous.as_ref() == Some(&probe) {
            calm += 1;
            if calm >= RENDER_CALM_SAMPLES {
                return true;
            }
        } else {
            calm = 0;
        }
        previous = Some(probe);
        tokio::time::sleep(tokio::time::Duration::from_millis(RENDER_SAMPLE_MS)).await;
    }
    false
}

/// Walks a page that is taller than the viewport down to its bottom and back to
/// the top, so what only appears while scrolling (lazy images, virtualised
/// lists) is on the page when the text and the capture are taken.
#[cfg(feature = "browser")]
async fn scroll_through(page: &chromiumoxide::Page) {
    let Ok(start) = evaluate_json::<ScrollProbe>(page, SCROLL_PROBE_JS).await else {
        return;
    };
    if start.height <= start.viewport + RENDER_SCROLL_SLACK_PX || start.viewport == 0 {
        return;
    }
    let step = (start.viewport as f64 * 0.9).max(200.0) as i64;
    let mut previous_y = f64::NAN;
    for _ in 0..RENDER_SCROLL_MAX_STEPS {
        if page
            .evaluate(format!("window.scrollBy(0, {step});").as_str())
            .await
            .is_err()
        {
            break;
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(RENDER_SAMPLE_MS)).await;
        let Ok(now) = evaluate_json::<ScrollProbe>(page, SCROLL_PROBE_JS).await else {
            break;
        };
        let at_bottom = now.y + now.viewport as f64 >= now.height as f64;
        if at_bottom || now.y == previous_y {
            break;
        }
        previous_y = now.y;
    }
    let _ = page.evaluate("window.scrollTo(0, 0);").await;
    tokio::time::sleep(tokio::time::Duration::from_millis(RENDER_SAMPLE_MS)).await;
}

/// Open `urls` in a headless Chromium (the CDP backend that already exists),
/// each one until its network settles and after scrolling through it, and
/// return the final DOM text plus a capture per page. One browser for the whole
/// batch: launching one is the expensive part.
#[cfg(feature = "browser")]
pub async fn render_pages(urls: &[String]) -> anyhow::Result<Vec<RenderedPage>> {
    use chromiumoxide::cdp::browser_protocol::page::CaptureScreenshotFormat;

    if urls.is_empty() {
        return Ok(Vec::new());
    }
    let profile = new_profile_dir();
    let slot = Arc::new(tokio::sync::Mutex::new(session::BrowserSlotState::default()));
    // Headless and on its own profile: rendering is a reading tool, not a
    // session of the person's — it must work with nobody logged in anywhere.
    let sess =
        session::BrowserSession::launch(None, None, Arc::clone(&slot), true, &profile).await?;

    // Desktop viewport, the same shape `browser_resize` sets: a phone-sized
    // layout would give a different page and a cramped capture. Failing here is
    // not worth a failed fetch — the render goes on at the default size.
    if let Ok(params) = SetDeviceMetricsOverrideParams::builder()
        .width(RENDER_VIEWPORT_WIDTH as i64)
        .height(RENDER_VIEWPORT_HEIGHT as i64)
        .device_scale_factor(1.0)
        .mobile(false)
        .build()
    {
        let _ = sess.page.execute(params).await;
    }

    let mut pages = Vec::with_capacity(urls.len());
    let mut failure: Option<anyhow::Error> = None;
    for url in urls {
        let attempt = async {
            sess.page.goto(url.as_str()).await?;
            wait_for_calm(&sess.page).await;
            scroll_through(&sess.page).await;

            let text = match sess.page.evaluate(VISIBLE_TEXT_JS).await {
                Ok(result) => result
                    .value()
                    .and_then(|value| value.as_str())
                    .unwrap_or_default()
                    .to_string(),
                Err(error) => return Err(anyhow::anyhow!("reading the page text failed: {error}")),
            };
            let final_url = sess.page.url().await?.unwrap_or_else(|| url.clone());
            let title = sess.page.get_title().await.ok().flatten();
            let password_field = sess
                .page
                .evaluate(PASSWORD_FIELD_JS)
                .await
                .ok()
                .and_then(|result| result.value().and_then(|value| value.as_bool()))
                .unwrap_or(false);

            // A capture that fails costs the picture, not the text: the model
            // still gets the page.
            let screenshot = match sess
                .page
                .screenshot(
                    ScreenshotParams::builder()
                        .format(CaptureScreenshotFormat::Png)
                        .build(),
                )
                .await
            {
                Ok(bytes) => {
                    match save_capture_for_model(&bytes, "blazer-web-render-screenshot").await {
                        Ok((path, size, dimensions)) => {
                            Some(capture_block(&path, size, dimensions))
                        }
                        Err(error) => {
                            tracing::warn!(%error, "the rendered page's capture could not be saved");
                            None
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "the rendered page's capture failed");
                    None
                }
            };

            Ok::<RenderedPage, anyhow::Error>(RenderedPage {
                requested_url: url.clone(),
                final_url,
                title,
                text,
                password_field,
                screenshot,
            })
        };
        match attempt.await {
            Ok(page) => pages.push(page),
            Err(error) => {
                failure = Some(error.context(format!("render failed for {url}")));
                break;
            }
        }
    }

    // Dropping the session kills the Chromium we launched (it is not a
    // `connect`-ed one) and its profile goes with it.
    drop(sess);
    let _ = std::fs::remove_dir_all(&profile);
    match failure {
        Some(error) => Err(error),
        None => Ok(pages),
    }
}

// ─── Stubs for when feature is not enabled ────────────────────────────────────

/// Without the `browser` feature there is no Chromium to ask: the surface says
/// so instead of pretending to have rendered the page.
#[cfg(not(feature = "browser"))]
pub async fn render_pages(_urls: &[String]) -> anyhow::Result<Vec<RenderedPage>> {
    Err(anyhow::anyhow!(super::web::NO_BROWSER_RENDER))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_open(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
    _tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    _preference: Option<&str>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_navigate(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_screenshot(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_click(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_type(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_evaluate(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_content(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_resize(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_console(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_close(
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_snapshot(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_click_ax(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_wait_for(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_network(
    _args: serde_json::Value,
    _session: Arc<tokio::sync::Mutex<Option<()>>>,
) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "browser feature not enabled. Rebuild blazer-core with --features browser"
    ))
}
