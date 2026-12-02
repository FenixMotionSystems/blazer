use std::path::{Path, PathBuf};

/// The person's home folder.
///
/// `HOME` wins when it is set and not empty: tests and isolated installs point
/// it at a temporary folder. Windows usually has no `HOME`, so `USERPROFILE`
/// answers there; `dirs::home_dir()` is the last resort on any platform
/// (`SHGetKnownFolderPath` on Windows, the passwd entry on Unix).
pub fn home_dir() -> Option<PathBuf> {
    home_dir_with(|name| std::env::var_os(name), dirs::home_dir)
}

/// [`home_dir`] with the environment and the platform's own answer open to
/// tests: the Windows layout cannot be exercised on Linux otherwise.
fn home_dir_with(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    platform_home: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let non_empty = |name: &str| var(name).filter(|value| !value.is_empty());
    non_empty("HOME")
        .map(PathBuf::from)
        .or_else(|| non_empty("USERPROFILE").map(PathBuf::from))
        .or_else(platform_home)
}

pub fn load_dotenv_for_path(anchor: Option<&Path>) {
    let mut candidates = Vec::new();

    if let Some(dir) = anchor {
        candidates.push(dir.join(".env.local"));
        candidates.push(dir.join(".env"));
    }

    // Blazer's own file, so it follows `blazer_dir()`: a build under test reads
    // the barrier's (absent) copy, never the person's environment.
    candidates.push(crate::machine_guard::blazer_dir().join("blazer.env"));

    for candidate in candidates {
        if candidate.is_file() {
            let _ = dotenvy::from_path(&candidate);
        }
    }
}

pub fn expand_env_placeholders(input: &str) -> String {
    let mut rendered = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(open_rel) = input[cursor..].find("${") {
        let open = cursor + open_rel;
        rendered.push_str(&input[cursor..open]);

        let expr_start = open + 2;
        let Some(close_rel) = input[expr_start..].find('}') else {
            rendered.push_str(&input[open..]);
            return rendered;
        };

        let close = expr_start + close_rel;
        let expression = &input[expr_start..close];
        let (name, fallback) = expression
            .split_once(":-")
            .map(|(key, default)| (key.trim(), Some(default)))
            .unwrap_or((expression.trim(), None));

        let value = std::env::var(name)
            .ok()
            .filter(|current| !current.trim().is_empty())
            .or_else(|| fallback.map(ToString::to_string))
            .unwrap_or_default();

        rendered.push_str(&value);
        cursor = close + 1;
    }

    rendered.push_str(&input[cursor..]);
    rendered
}

/// Which command shell the host runtime should assume for generated commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Pwsh,
    PowerShell,
    Bash,
    Cmd,
}

impl ShellKind {
    /// Detect the best command shell for this host runtime.
    ///
    /// This intentionally mirrors the runtime used by the Bash tool instead of
    /// reading the interactive parent shell, so prompts stay aligned with the
    /// execution environment available to the agent.
    pub fn detect() -> Self {
        #[cfg(target_os = "windows")]
        {
            if std::process::Command::new("pwsh")
                .arg("--version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
            {
                return Self::Pwsh;
            }
            if std::process::Command::new("powershell")
                .arg("-version")
                .output()
                .map(|output| output.status.success())
                .unwrap_or(false)
            {
                return Self::PowerShell;
            }
            Self::Cmd
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self::Bash
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Pwsh => "PowerShell 7 (pwsh)",
            Self::PowerShell => "Windows PowerShell 5",
            Self::Bash => "bash",
            Self::Cmd => "cmd",
        }
    }

    pub fn usage_hint(&self) -> &'static str {
        match self {
            Self::Pwsh | Self::PowerShell =>
                "Use native PowerShell cmdlets: Get-Content, Get-ChildItem, Copy-Item, \
                 Remove-Item, Get-Location, Select-String, Measure-Object. \
                 Avoid pure-Unix syntax (find, sed, awk, grep -r). \
                 Prefer dedicated project tools over shell one-liners when possible. \
                 Cross-platform tools typically available: cargo, git, rg (ripgrep).",
            Self::Bash =>
                "Use bash syntax. Standard Unix commands are available (ls, cat, find, grep, sed, awk). \
                 Prefer rg over grep -r when available. \
                 Prefer dedicated project tools over shell search commands when possible.",
            Self::Cmd =>
                "Use cmd.exe syntax. Prefer cross-platform tools when possible: cargo, git, rg, rustfmt.",
        }
    }
}

/// One-line execution-environment summary for shared system prompts.
pub fn environment_info() -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let shell = ShellKind::detect();
    format!(
        "OS: {os} ({arch}) | Shell: {shell_name} | {hint}",
        shell_name = shell.name(),
        hint = shell.usage_hint(),
    )
}

/// `HOME` and `USERPROFILE` are process-wide and a crate's tests share one
/// process, so every test that redirects them has to agree on one lock.
#[cfg(test)]
pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard};

    static HOME_LOCK: Mutex<()> = Mutex::new(());

    pub(crate) fn home_lock() -> MutexGuard<'static, ()> {
        HOME_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Points home resolution somewhere else while it lives, restoring both
    /// variables (including their absence) on drop.
    pub(crate) struct HomeGuard {
        previous_home: Option<OsString>,
        previous_userprofile: Option<OsString>,
    }

    impl HomeGuard {
        /// The POSIX layout: `HOME` set, no `USERPROFILE`.
        pub(crate) fn with_home(home: &Path) -> Self {
            Self::new(Some(home), None)
        }

        /// The Windows layout: no `HOME`, the person's folder in `USERPROFILE`.
        pub(crate) fn with_userprofile(profile: &Path) -> Self {
            Self::new(None, Some(profile))
        }

        fn new(home: Option<&Path>, userprofile: Option<&Path>) -> Self {
            let previous_home = std::env::var_os("HOME");
            let previous_userprofile = std::env::var_os("USERPROFILE");
            set("HOME", home);
            set("USERPROFILE", userprofile);
            Self {
                previous_home,
                previous_userprofile,
            }
        }
    }

    fn set(name: &str, value: Option<&Path>) {
        match value {
            Some(path) => std::env::set_var(name, path),
            None => std::env::remove_var(name),
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match self.previous_home.take() {
                Some(home) => std::env::set_var("HOME", home),
                None => std::env::remove_var("HOME"),
            }
            match self.previous_userprofile.take() {
                Some(profile) => std::env::set_var("USERPROFILE", profile),
                None => std::env::remove_var("USERPROFILE"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(*value))
        }
    }

    #[test]
    fn home_wins_when_it_is_set() {
        let home = home_dir_with(vars(&[("HOME", "/tmp/hogar")]), || {
            Some(PathBuf::from("/home/de-verdad"))
        });
        assert_eq!(home, Some(PathBuf::from("/tmp/hogar")));
    }

    #[test]
    fn an_empty_home_is_not_a_home() {
        let home = home_dir_with(vars(&[("HOME", "")]), || Some(PathBuf::from("/home/ana")));
        assert_eq!(home, Some(PathBuf::from("/home/ana")));
    }

    /// Windows usually has no `HOME`: the person's folder is `USERPROFILE`.
    #[test]
    fn userprofile_answers_when_there_is_no_home() {
        let home = home_dir_with(vars(&[("USERPROFILE", r"C:\Users\ana")]), || {
            Some(PathBuf::from("/home/del-sistema"))
        });
        assert_eq!(home, Some(PathBuf::from(r"C:\Users\ana")));
    }

    #[test]
    fn the_platform_answer_is_the_last_resort() {
        let home = home_dir_with(vars(&[]), || Some(PathBuf::from("/home/ana")));
        assert_eq!(home, Some(PathBuf::from("/home/ana")));
    }

    #[test]
    fn the_real_lookup_reads_the_live_environment() {
        let _lock = test_env::home_lock();
        let dir = tempfile::tempdir().unwrap();
        let _guard = test_env::HomeGuard::with_home(dir.path());
        assert_eq!(home_dir(), Some(dir.path().to_path_buf()));
    }
}
