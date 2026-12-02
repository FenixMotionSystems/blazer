use std::process::{Command, Stdio};

fn clean_terminal_title(title: &str) -> String {
    let clean: String = title
        .chars()
        .filter(|ch| !ch.is_control())
        .take(120)
        .collect();
    if clean.trim().is_empty() {
        "Blazer".to_string()
    } else {
        clean
    }
}

/// Set the host terminal/tab title through the portable OSC command emitted by
/// crossterm. Session names are user-controlled, so control characters are
/// stripped before they reach the terminal.
pub fn set_terminal_title(title: &str) -> bool {
    let title = clean_terminal_title(title);
    crossterm::execute!(std::io::stdout(), crossterm::terminal::SetTitle(title)).is_ok()
}

/// Open a URL or file with the operating system's default application.
///
/// Windows has no `start.exe`: `start` is a `cmd.exe` builtin, so trying to
/// spawn it directly always fails. `rundll32` invokes the shell file-protocol
/// handler without routing an untrusted URL through command-line parsing.
pub fn open_external(target: &str) -> bool {
    // A test build never opens the person's browser. Seen on 01-12: the
    // ChatGPT modal tests opened two real «auth.openai.com … continuar en
    // Codex» login tabs on the desktop of whoever ran the suite. Report
    // «opened» so the code under test takes its normal path.
    if super::machine_guard::barred() {
        super::machine_guard::stopped(super::machine_guard::MachineExit::Open(
            target.to_string(),
        ));
        return true;
    }
    #[cfg(target_os = "windows")]
    let mut command = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let mut command = Command::new("rundll32.exe");
        command.args(["url.dll,FileProtocolHandler", target]);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(target);
        command
    };

    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(target);
        command
    };

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    return false;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::{clean_terminal_title, open_external};
    use crate::tui::machine_guard::MachineExit;
    use crate::tui::machine_guard_tests::Sentinels;

    #[test]
    fn terminal_titles_cannot_inject_escape_sequences() {
        assert_eq!(
            clean_terminal_title("Build\u{1b}]0;owned\u{7}"),
            "Build]0;owned"
        );
        assert_eq!(clean_terminal_title("\r\n\t"), "Blazer");
    }

    /// The 01-12 harm: a modal test opened real login tabs. In a test build the
    /// request must stop at the door — recorded, reported as done, and with no
    /// program launched (`Sentinels` proves the last part).
    #[test]
    fn a_test_build_never_opens_the_browser() {
        let sentinels = Sentinels::install();
        blazer_common::machine_guard::forget_attempts();
        let url = "https://auth.openai.com/authorize?state=t";

        assert!(open_external(url), "the caller takes its normal path");

        let asked = blazer_common::machine_guard::attempts();
        assert_eq!(
            asked
                .iter()
                .filter(|exit| **exit == MachineExit::Open(url.to_string()))
                .count(),
            1,
            "{asked:?}"
        );
        assert!(
            sentinels.ran().is_empty(),
            "nothing may be launched: {:?}",
            sentinels.ran()
        );
    }
}
