//! Which browsers are installed, and what driving each of them needs.
//!
//! Detection is one data-driven search over a [`DetectEnv`]: the same code
//! runs on a real machine ([`DetectEnv::from_environment`]) and over the
//! fake filesystem a test builds, so the Linux, macOS and Windows branches
//! are all exercised from any host. What each browser needs to be driven —
//! nothing for the Chromium family (CDP talks to the browser itself), a
//! WebDriver binary for the BiDi family — is part of the same table, because
//! a browser that is installed but cannot be started is a different row in
//! the selector, not a surprise at launch time.

use std::collections::HashMap;
use std::path::PathBuf;

/// How Blazer talks to one browser. The model never sees this; it only
/// decides which engine runs underneath the same `browser_*` tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserProtocol {
    /// Chrome DevTools Protocol, through chromiumoxide. Chromium family
    /// only, and no driver binary: the browser itself is the server.
    Cdp,
    /// WebDriver BiDi (W3C), through the browser's WebDriver binary
    /// (geckodriver, msedgedriver, safaridriver), which bridges the
    /// browser and Blazer's BiDi client.
    Bidi,
}

/// The platform detection searches, as data. `from_environment` fills it
/// from the real machine; tests build a fake one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Linux,
    Mac,
    Windows,
}

impl TargetOs {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            TargetOs::Mac
        } else if cfg!(target_os = "windows") {
            TargetOs::Windows
        } else {
            TargetOs::Linux
        }
    }
}

/// One browser found on the machine.
#[derive(Debug, Clone)]
pub struct DetectedBrowser {
    pub id: &'static str,
    pub display_name: &'static str,
    pub protocol: BrowserProtocol,
    pub executable: Option<PathBuf>,
    /// The WebDriver binary the BiDi transport needs. `None` for CDP
    /// browsers, where no driver exists.
    pub driver: Option<PathBuf>,
}

impl DetectedBrowser {
    pub fn usable(&self) -> bool {
        self.executable.is_some()
            && (self.protocol == BrowserProtocol::Cdp || self.driver.is_some())
    }
}

/// Where detection looks. Every field is a plain list of directories, so a
/// test points the whole search at a temporary directory.
#[derive(Debug, Clone, Default)]
pub struct DetectEnv {
    /// Binary directories searched by name (PATH and the well-known ones:
    /// `/usr/bin`, `/usr/local/bin`…). First hit wins.
    pub bin_dirs: Vec<PathBuf>,
    /// macOS `.app` directories (`/Applications`, `~/Applications`).
    pub app_dirs: Vec<PathBuf>,
    /// Flatpak export directories (`~/.local/share/flatpak/exports/bin`,
    /// `/var/lib/flatpak/exports/bin`), searched by app id.
    pub flatpak_dirs: Vec<PathBuf>,
    /// Snap export directories (`/snap/bin`), searched by snap name.
    pub snap_dirs: Vec<PathBuf>,
    /// Environment overrides (`CHROME_PATH`…), already resolved to paths.
    /// Checked for existence at detection time.
    pub env_paths: HashMap<&'static str, PathBuf>,
    /// Windows folders the well-known paths are built from, keyed by name
    /// (`localappdata`, `programfiles`, `programfilesx86`).
    pub windows_dirs: HashMap<&'static str, PathBuf>,
}

impl DetectEnv {
    /// The real machine's search paths.
    pub fn from_environment() -> Self {
        let target = TargetOs::current();
        let mut bin_dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).collect())
            .unwrap_or_default();
        bin_dirs.retain(|dir| !dir.as_os_str().is_empty());
        let mut env = DetectEnv {
            bin_dirs,
            ..Default::default()
        };
        match target {
            TargetOs::Linux => {
                for dir in ["/usr/local/bin", "/usr/bin", "/opt/bin"] {
                    env.bin_dirs.push(PathBuf::from(dir));
                }
                env.snap_dirs.push(PathBuf::from("/snap/bin"));
                env.snap_dirs.push(PathBuf::from("/var/lib/snapd/snap/bin"));
                if let Some(home) = std::env::var_os("HOME") {
                    let home = PathBuf::from(home);
                    env.flatpak_dirs.push(home.join(".local/share/flatpak/exports/bin"));
                }
                env.flatpak_dirs
                    .push(PathBuf::from("/var/lib/flatpak/exports/bin"));
            }
            TargetOs::Mac => {
                env.bin_dirs.push(PathBuf::from("/usr/local/bin"));
                env.app_dirs.push(PathBuf::from("/Applications"));
                if let Some(home) = std::env::var_os("HOME") {
                    env.app_dirs.push(PathBuf::from(home).join("Applications"));
                }
            }
            TargetOs::Windows => {
                for (key, var) in [
                    ("localappdata", "LOCALAPPDATA"),
                    ("programfiles", "PROGRAMFILES"),
                    ("programfilesx86", "ProgramFiles(x86)"),
                ] {
                    if let Some(value) = std::env::var_os(var) {
                        env.windows_dirs.insert(key, PathBuf::from(value));
                    }
                }
            }
        }
        for var in ALL_ENV_VARS {
            if let Some(value) = std::env::var_os(var) {
                env.env_paths.insert(var, PathBuf::from(value));
            }
        }
        env
    }
}

/// One place a browser's binary can be.
#[derive(Debug, Clone, Copy)]
enum Location {
    /// A binary name, searched in every bin dir.
    Bin(&'static str),
    /// A snap name, searched in the snap dirs.
    Snap(&'static str),
    /// A flatpak app id, searched in the flatpak export dirs.
    Flatpak(&'static str),
    /// macOS: a path relative to an app dir.
    App(&'static str),
    /// Windows: `<folder>\<tail>`, where `folder` names a windows_dirs entry.
    Win(&'static str, &'static str),
    /// Windows: a binary name (`chrome.exe`), searched in every bin dir.
    WinBin(&'static str),
}

/// One browser Blazer knows how to drive. The order of [`BROWSERS`] is the
/// order the selector shows them in.
struct BrowserSpec {
    id: &'static str,
    display_name: &'static str,
    protocol: BrowserProtocol,
    /// Environment variables that point straight at the binary, most
    /// specific first. They win over every search.
    binary_env: &'static [&'static str],
    /// Environment variables that point at the driver, then driver binary
    /// names searched in the bin dirs. Empty for CDP browsers.
    driver_env: &'static [&'static str],
    driver_names: &'static [&'static str],
    linux: &'static [Location],
    mac: &'static [Location],
    windows: &'static [Location],
}

const CHROME_ENV: &[&str] = &["CHROME_PATH"];
const CHROMIUM_ENV: &[&str] = &["CHROMIUM_PATH"];
const EDGE_ENV: &[&str] = &["EDGE_PATH", "MSEDGE_PATH"];
const BRAVE_ENV: &[&str] = &["BRAVE_PATH"];
const FIREFOX_ENV: &[&str] = &["FIREFOX_PATH"];
const ESR_ENV: &[&str] = &["FIREFOX_ESR_PATH", "FIREFOX_PATH"];
const LIBREWOLF_ENV: &[&str] = &["LIBREWOLF_PATH"];
const GECKODRIVER_ENV: &[&str] = &["GECKODRIVER_PATH"];
const GECKODRIVER_NAMES: &[&str] = &["geckodriver"];
const MSEDGEDRIVER_ENV: &[&str] = &["MSEDGEDRIVER_PATH", "EDGEDRIVER_PATH"];
const MSEDGEDRIVER_NAMES: &[&str] = &["msedgedriver"];
const SAFARIDRIVER_ENV: &[&str] = &["SAFARIDRIVER_PATH"];
const SAFARIDRIVER_NAMES: &[&str] = &["safaridriver"];

/// Every environment variable detection reads, so `from_environment` can
/// resolve them all in one place.
const ALL_ENV_VARS: &[&str] = &[
    "CHROME_PATH",
    "CHROMIUM_PATH",
    "EDGE_PATH",
    "MSEDGE_PATH",
    "BRAVE_PATH",
    "FIREFOX_PATH",
    "FIREFOX_ESR_PATH",
    "LIBREWOLF_PATH",
    "GECKODRIVER_PATH",
    "MSEDGEDRIVER_PATH",
    "EDGEDRIVER_PATH",
    "SAFARIDRIVER_PATH",
];

const BROWSERS: &[BrowserSpec] = &[
    BrowserSpec {
        id: "chrome",
        display_name: "Google Chrome",
        protocol: BrowserProtocol::Cdp,
        binary_env: CHROME_ENV,
        driver_env: &[],
        driver_names: &[],
        linux: &[
            Location::Bin("google-chrome"),
            Location::Bin("google-chrome-stable"),
            Location::Flatpak("com.google.Chrome"),
        ],
        mac: &[Location::App("Google Chrome.app/Contents/MacOS/Google Chrome")],
        windows: &[
            Location::Win("localappdata", r"Google\Chrome\Application\chrome.exe"),
            Location::Win("programfiles", r"Google\Chrome\Application\chrome.exe"),
            Location::WinBin("chrome.exe"),
        ],
    },
    BrowserSpec {
        id: "chromium",
        display_name: "Chromium",
        protocol: BrowserProtocol::Cdp,
        binary_env: CHROMIUM_ENV,
        driver_env: &[],
        driver_names: &[],
        linux: &[
            Location::Bin("chromium"),
            Location::Bin("chromium-browser"),
            Location::Snap("chromium"),
            Location::Flatpak("org.chromium.Chromium"),
        ],
        mac: &[Location::App("Chromium.app/Contents/MacOS/Chromium")],
        windows: &[Location::Win(
            "localappdata",
            r"Chromium\Application\chrome.exe",
        )],
    },
    BrowserSpec {
        id: "edge",
        display_name: "Microsoft Edge",
        // Edge is Chromium underneath, but it goes through BiDi: CDP and
        // Edge misbehave together (design of 28-07, kept here).
        protocol: BrowserProtocol::Bidi,
        binary_env: EDGE_ENV,
        driver_env: MSEDGEDRIVER_ENV,
        driver_names: MSEDGEDRIVER_NAMES,
        linux: &[
            Location::Bin("microsoft-edge"),
            Location::Bin("microsoft-edge-stable"),
        ],
        mac: &[Location::App(
            "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        )],
        windows: &[
            Location::Win(
                "programfilesx86",
                r"Microsoft\Edge\Application\msedge.exe",
            ),
            Location::Win("programfiles", r"Microsoft\Edge\Application\msedge.exe"),
        ],
    },
    BrowserSpec {
        id: "brave",
        display_name: "Brave",
        protocol: BrowserProtocol::Cdp,
        binary_env: BRAVE_ENV,
        driver_env: &[],
        driver_names: &[],
        linux: &[
            Location::Bin("brave"),
            Location::Bin("brave-browser"),
            Location::Flatpak("com.brave.Browser"),
        ],
        mac: &[Location::App(
            "Brave Browser.app/Contents/MacOS/Brave Browser",
        )],
        windows: &[Location::Win(
            "localappdata",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        )],
    },
    BrowserSpec {
        id: "firefox",
        display_name: "Firefox",
        protocol: BrowserProtocol::Bidi,
        binary_env: FIREFOX_ENV,
        driver_env: GECKODRIVER_ENV,
        driver_names: GECKODRIVER_NAMES,
        linux: &[
            Location::Bin("firefox"),
            Location::Snap("firefox"),
            Location::Flatpak("org.mozilla.firefox"),
        ],
        mac: &[Location::App("Firefox.app/Contents/MacOS/firefox")],
        windows: &[
            Location::Win("programfiles", r"Mozilla Firefox\firefox.exe"),
            Location::WinBin("firefox.exe"),
        ],
    },
    BrowserSpec {
        id: "firefox-esr",
        display_name: "Firefox ESR",
        protocol: BrowserProtocol::Bidi,
        binary_env: ESR_ENV,
        driver_env: GECKODRIVER_ENV,
        driver_names: GECKODRIVER_NAMES,
        linux: &[Location::Bin("firefox-esr")],
        mac: &[],
        windows: &[],
    },
    BrowserSpec {
        id: "librewolf",
        display_name: "LibreWolf",
        protocol: BrowserProtocol::Bidi,
        binary_env: LIBREWOLF_ENV,
        driver_env: GECKODRIVER_ENV,
        driver_names: GECKODRIVER_NAMES,
        linux: &[
            Location::Bin("librewolf"),
            Location::Flatpak("io.gitlab.librewolf-community"),
        ],
        mac: &[Location::App("LibreWolf.app/Contents/MacOS/librewolf")],
        windows: &[Location::Win("localappdata", r"LibreWolf\librewolf.exe")],
    },
    BrowserSpec {
        id: "safari",
        display_name: "Safari",
        protocol: BrowserProtocol::Bidi,
        binary_env: &[],
        driver_env: SAFARIDRIVER_ENV,
        driver_names: SAFARIDRIVER_NAMES,
        linux: &[],
        mac: &[Location::App("Safari.app/Contents/MacOS/Safari")],
        windows: &[],
    },
];

fn existing_file(path: &std::path::Path) -> Option<PathBuf> {
    path.is_file().then(|| path.to_path_buf())
}

/// Resolve one spec against the environment: env override first, then the
/// locations for the target OS, in order.
fn find_binary_in(spec: &BrowserSpec, target: TargetOs, env: &DetectEnv) -> Option<PathBuf> {
    for var in spec.binary_env {
        if let Some(path) = env.env_paths.get(*var) {
            if let Some(found) = existing_file(path) {
                return Some(found);
            }
        }
    }
    let locations: &[Location] = match target {
        TargetOs::Linux => spec.linux,
        TargetOs::Mac => spec.mac,
        TargetOs::Windows => spec.windows,
    };
    for location in locations {
        let found = match location {
            Location::Bin(name) | Location::WinBin(name) => env
                .bin_dirs
                .iter()
                .find_map(|dir| existing_file(&dir.join(name))),
            Location::Snap(name) => env
                .snap_dirs
                .iter()
                .find_map(|dir| existing_file(&dir.join(name))),
            Location::Flatpak(app) => env
                .flatpak_dirs
                .iter()
                .find_map(|dir| existing_file(&dir.join(app))),
            Location::App(tail) => env
                .app_dirs
                .iter()
                .find_map(|dir| existing_file(&dir.join(tail))),
            Location::Win(folder, tail) => env
                .windows_dirs
                .get(*folder)
                // The tails are written the Windows way (`Microsoft\Edge\…`);
                // joining by components keeps the same search working when
                // the host of the day is not Windows (the test that checks
                // this runs on any machine).
                .and_then(|dir| {
                    let path = tail
                        .split(['\\', '/'])
                        .fold(dir.clone(), |path, part| path.join(part));
                    existing_file(&path)
                }),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The WebDriver binary a BiDi browser needs, when there is one on the
/// machine. CDP browsers answer `None` because they need no driver.
fn find_driver_in(spec: &BrowserSpec, env: &DetectEnv) -> Option<PathBuf> {
    for var in spec.driver_env {
        if let Some(path) = env.env_paths.get(*var) {
            if let Some(found) = existing_file(path) {
                return Some(found);
            }
        }
    }
    spec.driver_names.iter().find_map(|name| {
        env.bin_dirs
            .iter()
            .find_map(|dir| existing_file(&dir.join(name)))
    })
}

/// Detect every browser the environment exposes, in selector order. The
/// same executable twice (a `CHROME_PATH` that points at the `chromium`
/// the PATH search would find) is one entry: it is one browser.
pub fn detect_browsers_with(target: TargetOs, env: &DetectEnv) -> Vec<DetectedBrowser> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut found = Vec::new();
    for spec in BROWSERS {
        let Some(executable) = find_binary_in(spec, target, env) else {
            continue;
        };
        let canonical =
            std::fs::canonicalize(&executable).unwrap_or_else(|_| executable.clone());
        if seen.iter().any(|path| path == &canonical) {
            continue;
        }
        seen.push(canonical);
        found.push(DetectedBrowser {
            id: spec.id,
            display_name: spec.display_name,
            protocol: spec.protocol,
            executable: Some(executable),
            driver: find_driver_in(spec, env),
        });
    }
    found
}

/// Detect the browsers installed on this machine.
pub fn detect_browsers() -> Vec<DetectedBrowser> {
    detect_browsers_with(TargetOs::current(), &DetectEnv::from_environment())
}

/// The id the person's saved choice holds, when it names a known browser.
/// An alias ("google-chrome") is accepted, so a choice saved by an older
/// Blazer still resolves.
pub fn normalize_browser_id(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "google-chrome" | "googlechrome" => "chrome".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake machine: a temporary directory with the shape of a
    /// filesystem, and the dirs detection is told to search.
    struct FakeMachine {
        root: tempfile::TempDir,
    }

    impl FakeMachine {
        fn new() -> Self {
            Self {
                root: tempfile::tempdir().unwrap(),
            }
        }

        /// Create an executable file under `<root>/<relative>` and return
        /// its full path.
        fn install(&self, relative: &str) -> PathBuf {
            let path = self.root.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
            path
        }

        /// A Linux machine: bin, flatpak and snap export dirs.
        fn linux_env(&self) -> DetectEnv {
            DetectEnv {
                bin_dirs: vec![self.root.path().join("usr/bin")],
                flatpak_dirs: vec![self
                    .root
                    .path()
                    .join("home/.local/share/flatpak/exports/bin")],
                snap_dirs: vec![self.root.path().join("snap/bin")],
                ..DetectEnv::default()
            }
        }
    }

    fn find<'a>(browsers: &'a [DetectedBrowser], id: &str) -> &'a DetectedBrowser {
        browsers
            .iter()
            .find(|browser| browser.id == id)
            .unwrap_or_else(|| panic!("{id} not detected: {browsers:?}"))
    }

    /// The Chromium family drives over CDP with no driver binary, and Brave
    /// — a browser the old detection never saw — is one of them.
    #[test]
    fn chromium_family_is_cdp_and_needs_no_driver() {
        let machine = FakeMachine::new();
        machine.install("usr/bin/chromium");
        machine.install("usr/bin/brave");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        assert_eq!(detected.len(), 2, "exactly the two installed: {detected:?}");
        let chromium = find(&detected, "chromium");
        assert_eq!(chromium.protocol, BrowserProtocol::Cdp);
        assert!(chromium.usable());
        assert!(chromium.driver.is_none(), "CDP needs no driver");
        let brave = find(&detected, "brave");
        assert_eq!(brave.protocol, BrowserProtocol::Cdp);
        assert!(brave.usable());
    }

    /// The Firefox family drives over BiDi and needs geckodriver; one that
    /// is missing makes the browser unusable, not invisible: the selector
    /// shows it and the launch explains what to install.
    #[test]
    fn firefox_family_is_bidi_and_needs_geckodriver() {
        let machine = FakeMachine::new();
        machine.install("usr/bin/firefox");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        let firefox = find(&detected, "firefox");
        assert_eq!(firefox.protocol, BrowserProtocol::Bidi);
        assert!(!firefox.usable(), "no geckodriver installed");

        machine.install("usr/bin/geckodriver");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        let firefox = find(&detected, "firefox");
        assert_eq!(
            firefox
                .driver
                .as_ref()
                .map(|path| path.file_name().unwrap().to_string_lossy().to_string()),
            Some("geckodriver".to_string())
        );
        assert!(firefox.usable());
    }

    /// Firefox arrives by Flatpak and by Snap on many Linux machines; both
    /// export dirs are searched before giving up.
    #[test]
    fn firefox_is_found_through_flatpak_and_snap() {
        let machine = FakeMachine::new();
        machine.install("home/.local/share/flatpak/exports/bin/org.mozilla.firefox");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].id, "firefox");

        let machine = FakeMachine::new();
        machine.install("snap/bin/firefox");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].id, "firefox");
    }

    /// Edge and the ESR and LibreWolf builds of Firefox are their own rows.
    #[test]
    fn edge_esr_and_librewolf_are_their_own_rows() {
        let machine = FakeMachine::new();
        machine.install("usr/bin/microsoft-edge");
        machine.install("usr/bin/firefox-esr");
        machine.install("usr/bin/librewolf");
        machine.install("usr/bin/geckodriver");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        let edge = find(&detected, "edge");
        assert_eq!(edge.protocol, BrowserProtocol::Bidi);
        assert!(!edge.usable(), "msedgedriver missing");
        let esr = find(&detected, "firefox-esr");
        assert!(esr.usable(), "geckodriver is installed");
        let librewolf = find(&detected, "librewolf");
        assert!(librewolf.usable());
    }

    /// An environment override points straight at the binary and wins over
    /// every search; a stale one (a path that no longer exists) is ignored
    /// rather than hiding the browser the PATH search would find.
    #[test]
    fn env_override_wins_and_a_stale_one_is_ignored() {
        let machine = FakeMachine::new();
        let edge = machine.install("opt/edge/msedge");
        machine.install("usr/bin/chromium");
        let mut env = machine.linux_env();
        env.env_paths.insert("EDGE_PATH", edge.clone());
        env.env_paths
            .insert("CHROME_PATH", machine.root.path().join("gone/chrome"));
        let detected = detect_browsers_with(TargetOs::Linux, &env);
        let found_edge = find(&detected, "edge");
        assert_eq!(found_edge.executable.as_ref(), Some(&edge));
        let chromium = find(&detected, "chromium");
        assert!(
            chromium.executable.is_some(),
            "the stale CHROME_PATH did not hide chromium"
        );
    }

    /// Two specs that resolve to the same file are one browser, not two
    /// rows: `FIREFOX_ESR_PATH` pointing at the `firefox` the PATH already
    /// found does not duplicate it.
    #[test]
    fn the_same_executable_is_one_row() {
        let machine = FakeMachine::new();
        machine.install("usr/bin/firefox");
        machine.install("usr/bin/geckodriver");
        let mut env = machine.linux_env();
        env.env_paths.insert(
            "FIREFOX_ESR_PATH",
            machine.root.path().join("usr/bin/firefox"),
        );
        let detected = detect_browsers_with(TargetOs::Linux, &env);
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].id, "firefox");
    }

    /// The macOS and Windows branches are the same data-driven search, so
    /// they are testable from any host: the `.app` and `Program Files`
    /// layouts resolve against a fake machine.
    #[test]
    fn mac_and_windows_layouts_are_data_driven() {
        let machine = FakeMachine::new();
        machine.install("Applications/Firefox.app/Contents/MacOS/firefox");
        machine
            .install("Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
        let env = DetectEnv {
            app_dirs: vec![machine.root.path().join("Applications")],
            ..DetectEnv::default()
        };
        let detected = detect_browsers_with(TargetOs::Mac, &env);
        assert_eq!(detected.len(), 2, "{detected:?}");
        assert_eq!(
            find(&detected, "firefox").protocol,
            BrowserProtocol::Bidi
        );
        assert_eq!(find(&detected, "chrome").protocol, BrowserProtocol::Cdp);

        let machine = FakeMachine::new();
        machine.install("Program Files (x86)/Microsoft/Edge/Application/msedge.exe");
        let env = DetectEnv {
            windows_dirs: [(
                "programfilesx86",
                machine.root.path().join("Program Files (x86)"),
            )]
            .into_iter()
            .collect(),
            ..DetectEnv::default()
        };
        let detected = detect_browsers_with(TargetOs::Windows, &env);
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].id, "edge");
    }

    /// Safari has no locations off macOS, so no file placed in the Linux
    /// search makes it appear.
    #[test]
    fn safari_never_appears_off_macos() {
        let machine = FakeMachine::new();
        machine.install("usr/bin/safaridriver");
        let detected = detect_browsers_with(TargetOs::Linux, &machine.linux_env());
        assert!(detected.is_empty(), "{detected:?}");
    }

    /// The old spellings of a saved choice still resolve to the row the
    /// selector shows.
    #[test]
    fn saved_choice_aliases_resolve() {
        assert_eq!(normalize_browser_id("Google-Chrome "), "chrome");
        assert_eq!(normalize_browser_id("firefox"), "firefox");
        assert_eq!(normalize_browser_id("Firefox-ESR"), "firefox-esr");
    }
}
