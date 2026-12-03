//! Which terminal Blazer is running in, and what its keyboard can be trusted
//! to send.
//!
//! Every terminal mangles at least one chord: Windows Terminal and VS Code
//! keep Ctrl+V for their own paste, GNOME Terminal pastes with Ctrl+Shift+V,
//! and Shift+Enter only reaches the application when the terminal speaks an
//! enhanced keyboard protocol. Guessing from the key that arrives cannot tell
//! "the terminal swallowed it" from "the person never pressed it", so the
//! terminal is identified from the environment once, at startup, and the TUI
//! says what is missing instead of staying silent.
//!
//! The table here is documentation with a type: `keymap` reads the actions,
//! `docs/terminal-keyboard-support.md` is the prose, and the tests in
//! `keymap` feed each terminal's real sequences through the same table.

use std::collections::HashMap;

/// The environment, behind a trait so detection is testable without touching
/// the process's own.
pub(super) trait EnvSource {
    fn get(&self, name: &str) -> Option<String>;

    fn present(&self, name: &str) -> bool {
        self.get(name).is_some_and(|value| !value.is_empty())
    }
}

/// The process environment.
pub(super) struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// A fixed environment, for tests.
impl EnvSource for HashMap<String, String> {
    fn get(&self, name: &str) -> Option<String> {
        HashMap::get(self, name).cloned()
    }
}

/// The host OS decides part of the answer: on Windows the console itself
/// handles Ctrl+V, on macOS and Linux it is the terminal application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HostOs {
    Linux,
    MacOs,
    Windows,
    Other,
}

impl HostOs {
    pub(super) fn current() -> Self {
        Self::from_name(std::env::consts::OS)
    }

    fn from_name(name: &str) -> Self {
        match name {
            "linux" => Self::Linux,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            _ => Self::Other,
        }
    }
}

/// The terminal application, as far as the environment can tell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum TerminalFamily {
    Kitty,
    WezTerm,
    WindowsTerminal,
    /// The classic Windows console host, without Windows Terminal in front.
    ConHost,
    VsCode,
    Warp,
    /// GNOME Terminal and every other terminal built on VTE.
    Vte,
    Alacritty,
    Iterm2,
    Ghostty,
    #[default]
    Unknown,
}

impl TerminalFamily {
    /// Every family, so a test can walk the whole table. A new family that
    /// forgets a row stops compiling in `keys` before it can reach the docs.
    pub(super) const ALL: [Self; 11] = [
        Self::Kitty,
        Self::WezTerm,
        Self::WindowsTerminal,
        Self::ConHost,
        Self::VsCode,
        Self::Warp,
        Self::Vte,
        Self::Alacritty,
        Self::Iterm2,
        Self::Ghostty,
        Self::Unknown,
    ];

    /// The name the table and the input dump use.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::WezTerm => "wezterm",
            Self::WindowsTerminal => "windows-terminal",
            Self::ConHost => "conhost",
            Self::VsCode => "vscode",
            Self::Warp => "warp",
            Self::Vte => "vte",
            Self::Alacritty => "alacritty",
            Self::Iterm2 => "iterm2",
            Self::Ghostty => "ghostty",
            Self::Unknown => "unknown",
        }
    }

    /// The name a notice gives the person, not the one the log uses.
    pub(super) fn display_name(self) -> &'static str {
        match self {
            Self::Kitty => "kitty",
            Self::WezTerm => "WezTerm",
            Self::WindowsTerminal => "Windows Terminal",
            Self::ConHost => "the Windows console",
            Self::VsCode => "VS Code",
            Self::Warp => "Warp",
            Self::Vte => "GNOME Terminal",
            Self::Alacritty => "Alacritty",
            Self::Iterm2 => "iTerm2",
            Self::Ghostty => "Ghostty",
            Self::Unknown => "this terminal",
        }
    }

    /// How the terminal reports a key when it is asked for the enhanced
    /// protocol. `Legacy` is not a failure: the TUI sends the classic
    /// sequences and the `keymap` layer still understands them.
    pub(super) fn keyboard_protocol(self) -> KeyboardProtocol {
        match self {
            // WezTerm, Alacritty, Warp and iTerm2 can speak the kitty
            // protocol too. WezTerm ships it off by default, so the probe is
            // what decides; the table describes the protocol-on case.
            Self::Kitty | Self::WezTerm | Self::Ghostty | Self::Alacritty | Self::Warp
            | Self::Iterm2 => KeyboardProtocol::Kitty,
            // Windows Terminal can report key down/up as Win32 input records
            // (CSI ? 9001 h). Crossterm does not ask for it, but the table
            // says what the terminal is capable of.
            Self::WindowsTerminal => KeyboardProtocol::Win32,
            // VS Code's xterm.js has supported the kitty protocol since
            // 1.98, behind `terminal.integrated.enableKittyKeyboardProtocol`;
            // without that setting it stays a classic VT terminal. The probe
            // decides, so the table cannot promise it.
            Self::VsCode | Self::Vte | Self::ConHost | Self::Unknown => {
                KeyboardProtocol::Legacy
            }
        }
    }

    /// What a key does in this terminal, assuming Blazer asked for the
    /// enhanced protocol where the terminal has one.
    ///
    /// The table is exhaustive on purpose: a new family cannot reach the
    /// screen without somebody answering these six questions for it.
    pub(super) fn keys(self, os: HostOs) -> TerminalKeys {
        let _ = os;
        match self {
            // The kitty protocol makes Shift+Enter a key of its own and
            // leaves Ctrl+V to the application. The terminal's own paste is
            // Ctrl+Shift+V, and it arrives as bracketed paste.
            Self::Kitty | Self::WezTerm | Self::Ghostty | Self::Alacritty => TerminalKeys {
                shift_enter: Delivery::Key,
                ctrl_v: Delivery::Key,
                ctrl_shift_v: Delivery::Paste,
                alt_v: Delivery::Key,
                image_paste: ImagePaste::ClipboardShortcut,
            },
            // VTE has no keyboard protocol Blazer can ask for: Shift+Enter
            // is a plain CR and GNOME Terminal pastes with Ctrl+Shift+V.
            Self::Vte => TerminalKeys {
                shift_enter: Delivery::SameAsEnter,
                ctrl_v: Delivery::Key,
                ctrl_shift_v: Delivery::Paste,
                alt_v: Delivery::Key,
                image_paste: ImagePaste::ClipboardShortcut,
            },
            // The Windows console handles Ctrl+V itself, and its key records
            // keep Shift, so Shift+Enter is already distinguishable.
            Self::WindowsTerminal | Self::ConHost => TerminalKeys {
                shift_enter: Delivery::Key,
                ctrl_v: Delivery::Paste,
                ctrl_shift_v: Delivery::Paste,
                alt_v: Delivery::Key,
                image_paste: ImagePaste::ClipboardShortcut,
            },
            // VS Code keeps the paste chords for the workbench, but only on
            // Windows is Ctrl+V one of them: on Linux the terminal paste is
            // Ctrl+Shift+V and Ctrl+V reaches the application as 0x16, and on
            // macOS the paste is Cmd+V (review of lot 61, A3). An image pasted
            // on Windows is written to a temporary file and its path arrives
            // as text, which the attachment code understands.
            Self::VsCode => TerminalKeys {
                shift_enter: Delivery::SameAsEnter,
                ctrl_v: if os == HostOs::Windows {
                    Delivery::Paste
                } else {
                    Delivery::Key
                },
                ctrl_shift_v: Delivery::Paste,
                alt_v: Delivery::Key,
                image_paste: ImagePaste::FilePath,
            },
            // Warp speaks the kitty protocol since early 2026, so the table
            // takes that as the current case; older builds send a plain CR.
            // It does not bind Ctrl+V, which is why the key still arrives.
            Self::Warp => TerminalKeys {
                shift_enter: Delivery::Key,
                ctrl_v: Delivery::Key,
                ctrl_shift_v: if os == HostOs::MacOs {
                    Delivery::Key
                } else {
                    Delivery::Paste
                },
                alt_v: Delivery::Key,
                image_paste: ImagePaste::ClipboardShortcut,
            },
            // iTerm2 speaks enough of the kitty protocol for Shift+Enter to
            // arrive once the flags are pushed; its paste is Cmd+V.
            Self::Iterm2 => TerminalKeys {
                shift_enter: Delivery::Key,
                ctrl_v: Delivery::Key,
                ctrl_shift_v: Delivery::Key,
                alt_v: Delivery::Key,
                image_paste: ImagePaste::ClipboardShortcut,
            },
            Self::Unknown => TerminalKeys::legacy(),
        }
    }
}

/// The keyboard protocol a terminal speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyboardProtocol {
    /// CSI-u, the kitty keyboard protocol.
    Kitty,
    /// Windows console input records, or CSI ? 9001 h on the wire.
    Win32,
    /// Classic VT: Ctrl+V is 0x16, Shift+Enter is a plain CR.
    Legacy,
}

/// How one chord reaches Blazer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    /// A key event the application can tell apart.
    Key,
    /// The terminal pastes the clipboard itself and sends a paste event.
    Paste,
    /// The terminal cannot tell it from plain Enter.
    SameAsEnter,
}

/// What the terminal can do with an image on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ImagePaste {
    /// The terminal hands over a file path for the image (VS Code does this
    /// on Windows).
    FilePath,
    /// The terminal sends nothing for an image-only clipboard; Alt+V makes
    /// Blazer read the OS clipboard itself.
    ClipboardShortcut,
    /// The TUI runs on another machine over SSH: its clipboard is the remote
    /// one, so neither the terminal nor the OS has the picture.
    RemoteClipboard,
}

/// The six answers the documentation table gives per terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TerminalKeys {
    pub shift_enter: Delivery,
    pub ctrl_v: Delivery,
    pub ctrl_shift_v: Delivery,
    pub alt_v: Delivery,
    pub image_paste: ImagePaste,
}

impl TerminalKeys {
    /// A terminal nobody recognises: classic VT, no protocol, no promises.
    pub(super) fn legacy() -> Self {
        Self {
            shift_enter: Delivery::SameAsEnter,
            ctrl_v: Delivery::Key,
            ctrl_shift_v: Delivery::Key,
            alt_v: Delivery::Key,
            image_paste: ImagePaste::ClipboardShortcut,
        }
    }
}

/// A multiplexer between the terminal and Blazer. It can swallow the
/// enhanced protocol even when the terminal underneath speaks it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Multiplexer {
    Tmux,
    Screen,
    Zellij,
}

/// What Blazer knows about the terminal it was started in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TerminalProfile {
    pub family: TerminalFamily,
    pub os: HostOs,
    pub multiplexer: Option<Multiplexer>,
    pub wsl: bool,
    pub ssh: bool,
    /// `BLAZER_KEYBOARD_PROTOCOL=off` (or `on`) for the day a terminal's
    /// protocol is the thing that is broken.
    pub(super) keyboard_override: Option<bool>,
}

impl Default for HostOs {
    fn default() -> Self {
        Self::Other
    }
}

impl TerminalProfile {
    /// The profile of the terminal this process is running in.
    pub(super) fn detect() -> Self {
        Self::detect_from(&ProcessEnv, HostOs::current())
    }

    /// Detection over a given environment, so every rule has a test.
    ///
    /// `TERM_PROGRAM` is the terminal's own name and wins; the markers below
    /// cover terminals that leave it unset, and `TERM` is the last guess. A
    /// multiplexer does not hide the terminal: tmux preserves the markers, so
    /// the family is still known and only the protocol is in doubt.
    pub(super) fn detect_from(env: &dyn EnvSource, os: HostOs) -> Self {
        let term_program = env
            .get("TERM_PROGRAM")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let term = env.get("TERM").unwrap_or_default().to_ascii_lowercase();

        let family = match term_program.as_str() {
            "vscode" => TerminalFamily::VsCode,
            "wezterm" => TerminalFamily::WezTerm,
            "warpterminal" => TerminalFamily::Warp,
            "iterm.app" => TerminalFamily::Iterm2,
            "ghostty" => TerminalFamily::Ghostty,
            "alacritty" => TerminalFamily::Alacritty,
            "kitty" => TerminalFamily::Kitty,
            // tmux and screen put their own name here; fall through to the
            // markers and TERM, which still describe the terminal underneath.
            _ => {
                if env.present("KITTY_WINDOW_ID") || term == "xterm-kitty" {
                    TerminalFamily::Kitty
                } else if env.present("WEZTERM_PANE")
                    || env.present("WEZTERM_EXECUTABLE")
                    || term == "wezterm"
                    || term == "wezterm-mux"
                {
                    TerminalFamily::WezTerm
                } else if env.present("WT_SESSION") || env.present("WT_PROFILE_ID") {
                    TerminalFamily::WindowsTerminal
                } else if env.present("ALACRITTY_SOCKET")
                    || env.present("ALACRITTY_LOG")
                    || term == "alacritty"
                {
                    TerminalFamily::Alacritty
                } else if env.present("VTE_VERSION") {
                    TerminalFamily::Vte
                } else if env.present("WARP_IS_LOCAL_SHELL_SESSION")
                    || env.present("WARP_HONOR_PS1")
                {
                    TerminalFamily::Warp
                } else if env.present("VSCODE_INJECTION") || env.present("VSCODE_IPC_HOOK_CLI") {
                    TerminalFamily::VsCode
                } else if term == "xterm-ghostty" {
                    TerminalFamily::Ghostty
                } else if os == HostOs::Windows {
                    // No Windows Terminal in front: the console host itself.
                    TerminalFamily::ConHost
                } else {
                    TerminalFamily::Unknown
                }
            }
        };

        let multiplexer = if env.present("TMUX") || env.present("TMUX_PANE") {
            Some(Multiplexer::Tmux)
        } else if env.present("STY") {
            Some(Multiplexer::Screen)
        } else if env.present("ZELLIJ") {
            Some(Multiplexer::Zellij)
        } else {
            None
        };

        Self {
            family,
            os,
            multiplexer,
            wsl: env.present("WSL_DISTRO_NAME") || env.present("WSL_INTEROP"),
            ssh: env.present("SSH_CONNECTION") || env.present("SSH_TTY"),
            keyboard_override: keyboard_override(env),
        }
    }

    /// What the six inputs do here.
    pub(super) fn keys(&self) -> TerminalKeys {
        let mut keys = self.family.keys(self.os);
        if self.ssh {
            keys.image_paste = ImagePaste::RemoteClipboard;
        }
        keys
    }

    pub(super) fn keyboard_protocol(&self) -> KeyboardProtocol {
        self.family.keyboard_protocol()
    }

    /// Whether to push the kitty enhancement flags at startup. `probe` is
    /// crossterm's own answer to `CSI ? u`; the profile can refuse it where
    /// the protocol is known to break the terminal.
    pub(super) fn should_enable_keyboard_enhancement(&self, probe: bool) -> bool {
        if let Some(allowed) = self.keyboard_override {
            return allowed;
        }
        // xterm.js running a WSL shell can hide TERM_PROGRAM from the Linux
        // process, and pushing CSI-u there breaks dead-key composition. The
        // family is unknown in exactly that case, so the veto cannot wait for
        // `family == VsCode` (review of lot 61, A5): an unidentified WSL
        // profile is refused the same way. The same conservative choice codex
        // makes.
        if self.wsl && matches!(self.family, TerminalFamily::VsCode | TerminalFamily::Unknown) {
            return false;
        }
        probe
    }
}

/// `BLAZER_KEYBOARD_PROTOCOL=off` for a terminal whose protocol is the thing
/// that is broken; `on` forces the push even when the probe did not answer.
fn keyboard_override(env: &dyn EnvSource) -> Option<bool> {
    match env
        .get("BLAZER_KEYBOARD_PROTOCOL")
        .map(|value| value.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("0" | "off" | "false" | "no") => Some(false),
        Some("1" | "on" | "true" | "yes") => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn family_of(pairs: &[(&str, &str)], os: HostOs) -> TerminalFamily {
        TerminalProfile::detect_from(&env(pairs), os).family
    }

    #[test]
    fn kitty_is_recognised_by_its_term_and_by_its_window() {
        assert_eq!(
            family_of(&[("TERM", "xterm-kitty")], HostOs::Linux),
            TerminalFamily::Kitty
        );
        assert_eq!(
            family_of(&[("KITTY_WINDOW_ID", "1")], HostOs::Linux),
            TerminalFamily::Kitty
        );
    }

    #[test]
    fn wezterm_is_recognised_by_term_program_and_by_its_pane() {
        assert_eq!(
            family_of(&[("TERM_PROGRAM", "WezTerm")], HostOs::Linux),
            TerminalFamily::WezTerm
        );
        assert_eq!(
            family_of(&[("WEZTERM_PANE", "0")], HostOs::Linux),
            TerminalFamily::WezTerm
        );
    }

    #[test]
    fn windows_terminal_is_recognised_by_its_session() {
        assert_eq!(
            family_of(
                &[("WT_SESSION", "4f1c"), ("TERM_PROGRAM", "")],
                HostOs::Windows
            ),
            TerminalFamily::WindowsTerminal
        );
    }

    #[test]
    fn a_windows_console_without_windows_terminal_is_conhost() {
        assert_eq!(
            family_of(&[("TERM", "xterm")], HostOs::Windows),
            TerminalFamily::ConHost
        );
    }

    #[test]
    fn conhost_is_never_guessed_on_another_os() {
        assert_ne!(
            family_of(&[("TERM", "xterm")], HostOs::Linux),
            TerminalFamily::ConHost
        );
    }

    #[test]
    fn vs_code_is_recognised_by_term_program() {
        assert_eq!(
            family_of(&[("TERM_PROGRAM", "vscode")], HostOs::Linux),
            TerminalFamily::VsCode
        );
    }

    #[test]
    fn warp_is_recognised_by_term_program() {
        assert_eq!(
            family_of(&[("TERM_PROGRAM", "WarpTerminal")], HostOs::MacOs),
            TerminalFamily::Warp
        );
    }

    #[test]
    fn gnome_terminal_is_recognised_by_the_vte_version() {
        assert_eq!(
            family_of(&[("VTE_VERSION", "7603")], HostOs::Linux),
            TerminalFamily::Vte
        );
    }

    #[test]
    fn alacritty_is_recognised_by_its_socket_and_by_its_term() {
        assert_eq!(
            family_of(&[("ALACRITTY_SOCKET", "/run/user/1000/alacritty")], HostOs::Linux),
            TerminalFamily::Alacritty
        );
        assert_eq!(
            family_of(&[("TERM", "alacritty")], HostOs::Linux),
            TerminalFamily::Alacritty
        );
    }

    #[test]
    fn a_plain_xterm_is_unknown() {
        assert_eq!(
            family_of(&[("TERM", "xterm-256color")], HostOs::Linux),
            TerminalFamily::Unknown
        );
    }

    #[test]
    fn the_terminal_is_found_inside_a_multiplexer() {
        let profile = TerminalProfile::detect_from(
            &env(&[
                ("TERM_PROGRAM", "tmux"),
                ("TMUX", "/tmp/tmux-1000/default,123,0"),
                ("KITTY_WINDOW_ID", "1"),
            ]),
            HostOs::Linux,
        );
        assert_eq!(profile.family, TerminalFamily::Kitty);
        assert_eq!(profile.multiplexer, Some(Multiplexer::Tmux));
    }

    #[test]
    fn wsl_and_ssh_are_told_apart() {
        let wsl = TerminalProfile::detect_from(&env(&[("WSL_DISTRO_NAME", "Ubuntu")]), HostOs::Linux);
        assert!(wsl.wsl);
        assert!(!wsl.ssh);

        let ssh = TerminalProfile::detect_from(&env(&[("SSH_CONNECTION", "10.0.0.1 22 10.0.0.2 22")]), HostOs::Linux);
        assert!(ssh.ssh);
        assert!(!ssh.wsl);
    }

    #[test]
    fn kitty_wezterm_and_ghostty_speak_the_kitty_protocol() {
        for family in [
            TerminalFamily::Kitty,
            TerminalFamily::WezTerm,
            TerminalFamily::Ghostty,
            TerminalFamily::Alacritty,
            TerminalFamily::Warp,
            TerminalFamily::Iterm2,
        ] {
            assert_eq!(family.keyboard_protocol(), KeyboardProtocol::Kitty, "{family:?}");
        }
    }

    #[test]
    fn windows_terminal_reports_win32_input_and_the_rest_is_legacy() {
        assert_eq!(
            TerminalFamily::WindowsTerminal.keyboard_protocol(),
            KeyboardProtocol::Win32
        );
        for family in [
            TerminalFamily::ConHost,
            TerminalFamily::VsCode,
            TerminalFamily::Vte,
            TerminalFamily::Unknown,
        ] {
            assert_eq!(family.keyboard_protocol(), KeyboardProtocol::Legacy, "{family:?}");
        }
    }

    #[test]
    fn every_family_answers_the_six_questions() {
        for family in TerminalFamily::ALL {
            for os in [HostOs::Linux, HostOs::MacOs, HostOs::Windows] {
                let keys = family.keys(os);
                // Every row has to name the image answer; the exhaustive
                // `Delivery` match in the docs test is what keeps the prose
                // honest, this only proves there is a row at all.
                assert!(
                    matches!(
                        keys.image_paste,
                        ImagePaste::FilePath | ImagePaste::ClipboardShortcut
                    ),
                    "{family:?} on {os:?} must say what it does with an image"
                );
            }
        }
    }

    #[test]
    fn terminals_that_keep_ctrl_v_say_so() {
        for family in [
            TerminalFamily::WindowsTerminal,
            TerminalFamily::ConHost,
            TerminalFamily::VsCode,
        ] {
            assert_eq!(
                family.keys(HostOs::Windows).ctrl_v,
                Delivery::Paste,
                "{family:?} keeps Ctrl+V for its own paste"
            );
        }
        for family in [
            TerminalFamily::Kitty,
            TerminalFamily::WezTerm,
            TerminalFamily::Vte,
            TerminalFamily::Alacritty,
            TerminalFamily::Warp,
        ] {
            assert_eq!(
                family.keys(HostOs::Linux).ctrl_v,
                Delivery::Key,
                "{family:?} sends Ctrl+V to the application"
            );
        }
    }

    /// Review of lot 61 (A3): VS Code's workbench binds Ctrl+V on Windows
    /// only. On Linux the terminal paste is Ctrl+Shift+V and Ctrl+V arrives as
    /// 0x16; on macOS it is Cmd+V. The table said "Paste" for all three, so
    /// the notice blamed VS Code for a chord it never took.
    #[test]
    fn vs_code_pastes_with_ctrl_v_on_windows_and_nowhere_else() {
        assert_eq!(
            TerminalFamily::VsCode.keys(HostOs::Windows).ctrl_v,
            Delivery::Paste
        );
        for os in [HostOs::Linux, HostOs::MacOs] {
            assert_eq!(
                TerminalFamily::VsCode.keys(os).ctrl_v,
                Delivery::Key,
                "{os:?}: Ctrl+V is not the workbench's paste there"
            );
        }
    }

    #[test]
    fn warp_on_a_mac_pastes_with_cmd_v_not_with_ctrl_shift_v() {
        assert_eq!(
            TerminalFamily::Warp.keys(HostOs::MacOs).ctrl_shift_v,
            Delivery::Key
        );
        assert_eq!(
            TerminalFamily::Warp.keys(HostOs::Linux).ctrl_shift_v,
            Delivery::Paste
        );
    }

    #[test]
    fn on_a_classic_vte_shift_enter_is_plain_enter_and_ctrl_shift_v_pastes() {
        let keys = TerminalFamily::Vte.keys(HostOs::Linux);
        assert_eq!(keys.shift_enter, Delivery::SameAsEnter);
        assert_eq!(keys.ctrl_shift_v, Delivery::Paste);
    }

    #[test]
    fn alt_v_reaches_every_terminal() {
        for family in TerminalFamily::ALL {
            assert_eq!(
                family.keys(HostOs::Linux).alt_v,
                Delivery::Key,
                "{family:?}: Alt+V is ESC v, nothing claims it"
            );
        }
    }

    #[test]
    fn vs_code_hands_an_image_over_as_a_file_path() {
        assert_eq!(
            TerminalFamily::VsCode.keys(HostOs::Windows).image_paste,
            ImagePaste::FilePath
        );
    }

    #[test]
    fn over_ssh_the_clipboard_is_the_remote_one() {
        let profile = TerminalProfile::detect_from(&env(&[("SSH_TTY", "/dev/pts/3")]), HostOs::Linux);
        assert_eq!(profile.keys().image_paste, ImagePaste::RemoteClipboard);
    }

    #[test]
    fn the_keyboard_enhancement_follows_the_probe_where_the_terminal_is_ordinary() {
        let profile = TerminalProfile::detect_from(&env(&[("TERM", "xterm-kitty")]), HostOs::Linux);
        assert!(profile.should_enable_keyboard_enhancement(true));
        assert!(!profile.should_enable_keyboard_enhancement(false));
    }

    #[test]
    fn vs_code_inside_wsl_never_gets_the_enhanced_protocol() {
        // Review of lot 61 (A5): xterm.js running a WSL shell can hide
        // TERM_PROGRAM from the Linux process, and that is the case the veto
        // exists for: the family is unknown then, so testing `family == VsCode`
        // never fired. The test used to set TERM_PROGRAM=vscode, the case
        // where the family is known and the veto already worked.
        let hidden = TerminalProfile::detect_from(
            &env(&[("WSL_DISTRO_NAME", "Ubuntu")]),
            HostOs::Linux,
        );
        assert_eq!(
            hidden.family,
            TerminalFamily::Unknown,
            "TERM_PROGRAM is hidden, as xterm.js can hide it"
        );
        assert!(
            !hidden.should_enable_keyboard_enhancement(true),
            "an unidentified WSL profile must not get CSI-u"
        );

        // Recognised anyway (TERM_PROGRAM or VSCODE_INJECTION): same answer.
        let named = TerminalProfile::detect_from(
            &env(&[("WSL_DISTRO_NAME", "Ubuntu"), ("TERM_PROGRAM", "vscode")]),
            HostOs::Linux,
        );
        assert_eq!(named.family, TerminalFamily::VsCode);
        assert!(!named.should_enable_keyboard_enhancement(true));
    }

    #[test]
    fn the_override_says_yes_or_no_without_asking_the_probe() {
        let off = TerminalProfile::detect_from(
            &env(&[("TERM", "xterm-kitty"), ("BLAZER_KEYBOARD_PROTOCOL", "off")]),
            HostOs::Linux,
        );
        assert!(!off.should_enable_keyboard_enhancement(true));

        let on = TerminalProfile::detect_from(
            &env(&[("TERM", "xterm"), ("BLAZER_KEYBOARD_PROTOCOL", "on")]),
            HostOs::Linux,
        );
        assert!(on.should_enable_keyboard_enhancement(false));
    }
}
