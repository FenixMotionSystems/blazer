use std::path::{Path, PathBuf};

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub fn load_dotenv_for_path(anchor: Option<&Path>) {
    let mut candidates = Vec::new();

    if let Some(dir) = anchor {
        candidates.push(dir.join(".env.local"));
        candidates.push(dir.join(".env"));
    }

    if let Some(home) = home_dir() {
        candidates.push(home.join(".blazer").join("blazer.env"));
    }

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
