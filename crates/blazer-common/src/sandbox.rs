//! Bubblewrap jail builder shared by blazer-core's local workspace_exec and the
//! blazer-runner exec daemon. One source of truth for how a workspace command is
//! sandboxed: read-only system, read-write only the workspace dirs.
//!
//! The same file builds the agent's own jail for `auto`: the home read-only, the
//! folder writable, and on top of the read-only home the toolchain caches of
//! `AGENT_JAIL_CACHES` — data a tool rebuilds, not the person's work (lote 105b).
//! Its environment also says there is no session bus and no terminal, so a
//! remote order inside it fails at once instead of hanging (lote 105c).
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct WorkspaceManifest {
    pub surface: Option<String>,
    pub workspace_root: PathBuf,
    pub repo_dir: Option<PathBuf>,
    pub attachments_dir: PathBuf,
    pub artifacts_dir: PathBuf,
    pub scratch_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl WorkspaceManifest {
    pub fn is_web_surface(&self) -> bool {
        self.surface.as_deref() == Some("web")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Pwsh,       // PowerShell 7+ (cross-platform)
    PowerShell, // Windows PowerShell 5
    Bash,       // Unix bash
    Cmd,        // Windows cmd fallback
}

static DETECTED_SHELL: std::sync::OnceLock<ShellKind> = std::sync::OnceLock::new();

impl ShellKind {
    /// Detect the best available shell for this platform (cached after first call).
    pub fn detect() -> Self {
        *DETECTED_SHELL.get_or_init(|| {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                if std::process::Command::new("pwsh")
                    .arg("--version")
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
                {
                    return ShellKind::Pwsh;
                }
                if std::process::Command::new("powershell")
                    .arg("-version")
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .map(|o| o.status.success())
                    .unwrap_or(false)
                {
                    return ShellKind::PowerShell;
                }
                ShellKind::Cmd
            }
            #[cfg(not(target_os = "windows"))]
            ShellKind::Bash
        })
    }

    /// Human-readable name for the system prompt.
    pub fn name(&self) -> &'static str {
        match self {
            ShellKind::Pwsh => "PowerShell 7 (pwsh)",
            ShellKind::PowerShell => "Windows PowerShell 5",
            ShellKind::Bash => "bash",
            ShellKind::Cmd => "cmd",
        }
    }

    /// Hint to include in the system prompt so the model generates correct commands.
    pub fn usage_hint(&self) -> &'static str {
        match self {
            ShellKind::Pwsh | ShellKind::PowerShell =>
                "Use native PowerShell cmdlets: Get-Content, Get-ChildItem, Copy-Item, \
                 Remove-Item, Get-Location, Select-String, Measure-Object, Get-Process. \
                 Avoid pure-Unix syntax (find, sed, awk, grep -r) — they don't exist here. \
                 For file search use the Glob/Grep tools instead. \
                 Paths are Windows paths with a drive letter, e.g. E:\\fenix\\Deck \
                 (E:/fenix/Deck also works). Git Bash paths such as /e/fenix/Deck do not \
                 exist here. \
                 Cross-platform tools available: cargo, git, rg (ripgrep).",
            ShellKind::Bash =>
                "Use bash syntax. Standard Unix commands available (ls, cat, find, grep, sed, awk). \
                 Prefer rg over grep -r when available. \
                 For file search use the Glob/Grep tools instead of find/grep where possible.",
            ShellKind::Cmd =>
                "Use cmd.exe syntax. Prefer cross-platform tools: cargo, git, rustfmt.",
        }
    }
}

pub fn normalize_path(path: &Path) -> anyhow::Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(anyhow::anyhow!(
                        "Path traversal detected: {} would escape the root",
                        path.display()
                    ));
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

pub fn path_is_within(path: &Path, root: &Path) -> bool {
    // First gate: lexical traversal check (rejects ../../etc/passwd etc.)
    let (Ok(normalized_path), Ok(normalized_root)) = (normalize_path(path), normalize_path(root))
    else {
        return false;
    };
    // If the path exists on disk, resolve symlinks for the real check.
    if let Ok(canonical_root) = root.canonicalize() {
        let resolved = if let Ok(canonical_path) = path.canonicalize() {
            canonical_path
        } else {
            // path doesn't exist yet — walk up to the longest existing ancestor
            let mut ancestor = path.to_path_buf();
            let mut result = None;
            loop {
                if ancestor.exists() {
                    if let Ok(canonical_ancestor) = ancestor.canonicalize() {
                        let mut rebuilt = canonical_ancestor;
                        let relative = path.strip_prefix(&ancestor).unwrap_or(path);
                        for comp in relative.components() {
                            rebuilt.push(comp.as_os_str());
                        }
                        result = Some(rebuilt);
                    }
                    break;
                }
                match ancestor.parent() {
                    Some(parent) if parent != ancestor => ancestor = parent.to_path_buf(),
                    _ => break,
                }
            }
            match result {
                Some(r) => r,
                None => return normalized_path.starts_with(&normalized_root),
            }
        };
        return resolved.starts_with(&canonical_root);
    }
    // Canonicalization failed — rely on lexical check
    normalized_path.starts_with(&normalized_root)
}

pub fn bubblewrap_supported() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        return false;
    }

    #[cfg(target_os = "linux")]
    std::process::Command::new("bwrap")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

/// The jail's `/tmp` ceiling unless the operator pins another one: 512 MiB is
/// plenty of scratch for a build and small enough that a runaway one cannot
/// take the host's RAM with it. `BLAZER_RUNNER_TMPFS_MB` overrides it and `0`
/// lifts it on purpose.
pub const DEFAULT_TMPFS_BYTES: u64 = 512 * 1024 * 1024;

/// Optional hardening for the jail. `Default` is the SECURE profile: shared
/// network (npm/pip/cargo need it), a sized `/tmp` and the seccomp filter on.
/// The snippet runner opts into the stricter one (no network at all).
#[derive(Clone, Copy, Debug)]
pub struct SandboxOptions {
    /// `--unshare-net` instead of `--share-net`. The agent's workspace exec
    /// needs the network (npm/pip/cargo); a snippet written by a model that
    /// reads web pages must NOT egress from inside the host network.
    pub no_net: bool,
    /// Size limit (bytes) for the `/tmp` tmpfs. bwrap applies `--size` to the
    /// tmpfs mounted right after it. `None` = unlimited (half the RAM), which
    /// is now something to ask for: `BLAZER_RUNNER_TMPFS_MB=0`.
    pub tmpfs_bytes: Option<u64>,
    /// Attach the existing seccomp filter even when BLAZER_RUNNER_SECCOMP
    /// says no. Turns the filter ON for this profile; it does not design a
    /// new one.
    pub force_seccomp: bool,
}

/// Whether this machine lets a jail unshare the PID namespace.
///
/// The answer is a real probe, not a guess from the environment: a minimal
/// jail with `--unshare-pid` and a fresh `--proc /proc`, run once per process
/// and cached. Inside a Docker container the namespace can be created and
/// still fail at the procfs mount ("Can't mount proc on /newroot/proc:
/// Operation not permitted") even with CAP_SYS_ADMIN, and «am I in Docker»
/// gets it wrong in both directions. Where the probe fails the jail runs as
/// it did before, and the failure leaves a warning in the log saying the
/// processes are not isolated (lote 264).
pub fn pid_namespace_supported() -> bool {
    static PROBE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PROBE.get_or_init(probe_pid_namespace)
}

#[cfg(target_os = "linux")]
fn probe_pid_namespace() -> bool {
    if !bubblewrap_supported() {
        return false;
    }
    // The same namespace flags the preamble uses, plus the PID one and the
    // procfs mount that fails where the namespace is refused.
    let shell = if Path::new("/bin/bash").exists() {
        "/bin/bash"
    } else {
        "/usr/bin/bash"
    };
    let ok = std::process::Command::new("bwrap")
        .args([
            "--die-with-parent",
            "--unshare-user-try",
            "--unshare-ipc",
            "--unshare-uts",
            "--unshare-cgroup-try",
            "--unshare-pid",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--",
        ])
        .arg(shell)
        .args(["-c", "true"])
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    if !ok {
        tracing::warn!(
            "this machine refuses a PID namespace inside the jail (--unshare-pid with a fresh \
             /proc): jailed commands keep seeing and signalling the processes outside it"
        );
    }
    ok
}

#[cfg(not(target_os = "linux"))]
fn probe_pid_namespace() -> bool {
    false
}

/// The `/tmp` ceiling from a raw `BLAZER_RUNNER_TMPFS_MB`. Unset or unreadable
/// keeps the default, `0` lifts it, and a positive number is a size in MiB.
fn tmpfs_bytes_from(raw: Option<&str>) -> Option<u64> {
    match raw.map(str::trim) {
        None | Some("") => Some(DEFAULT_TMPFS_BYTES),
        Some("0") => None,
        Some(value) => match value.parse::<u64>() {
            Ok(mib) if mib > 0 => Some(mib * 1024 * 1024),
            _ => Some(DEFAULT_TMPFS_BYTES),
        },
    }
}

impl Default for SandboxOptions {
    fn default() -> Self {
        Self {
            no_net: false,
            tmpfs_bytes: tmpfs_bytes_from(std::env::var("BLAZER_RUNNER_TMPFS_MB").ok().as_deref()),
            force_seccomp: false,
        }
    }
}

/// A `bwrap` invocation, ready to run.
///
/// The jail sets the command's environment itself (`--clearenv` and
/// `--setenv`), so there is nothing to carry beside the program and its
/// arguments. That pair is what both callers need: a `std::process::Command`
/// for the runner and the web, and a `portable_pty::CommandBuilder` for an
/// interactive supershell, which is a different type for the same argv.
#[derive(Debug, Clone)]
pub struct JailInvocation {
    pub program: String,
    pub args: Vec<String>,
}

impl JailInvocation {
    pub fn into_std_command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.program);
        cmd.args(&self.args);
        cmd
    }
}

/// Everything both jails share: which namespaces, the network, `/proc`,
/// `/dev`, a private and sized `/tmp`, and an environment cleared down to the
/// few variables the command is meant to have.
///
/// In one place on purpose. The workspace jail and the agent's `auto` jail are
/// two mount sets, not two sandboxes: a flag that matters for containment
/// (capabilities dropped, environment cleared, no inherited secrets) must
/// never be present in one and missing from the other.
fn jail_preamble(options: &SandboxOptions) -> Vec<String> {
    let mut args: Vec<String> = [
        // Unshare selectively rather than `--unshare-all`. Every namespace is
        // unshared unconditionally except the PID one, which is asked for
        // below only when a real probe says this machine allows it.
        "--die-with-parent",
        "--new-session",
        // Drop ALL capabilities unconditionally. `--unshare-user-try` only
        // *tries* the user namespace; if it fails (some Docker configs) caps
        // would NOT be dropped. `--cap-drop ALL` guarantees the jailed process
        // has none.
        "--cap-drop",
        "ALL",
        "--unshare-user-try",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    // The PID namespace, when the machine allows it (lote 264). Without it a
    // jailed command sees every process of the person and can signal them —
    // in `auto` an agent killed the person's `codex app-server` that way
    // (21-12). Inside a Docker container `--unshare-pid` can make mounting a
    // fresh /proc fail even with CAP_SYS_ADMIN, so the decision is
    // `pid_namespace_supported`: a real minimal jail, run once and cached,
    // not a guess from the environment. It must come before `--proc /proc`,
    // the mount that fails where the namespace is refused. Where the probe
    // fails the jail runs as it did before, and the probe leaves a warning in
    // the log saying the processes are not isolated.
    if pid_namespace_supported() {
        args.push("--unshare-pid".into());
    }
    if options.no_net {
        args.push("--unshare-net".into());
    } else {
        // allow npm/pip/cargo to fetch packages
        args.push("--share-net".into());
    }
    args.extend(["--proc", "/proc", "--dev", "/dev"].map(str::to_string));
    // bwrap hands the jailed process a copy of ITS OWN environment unless it is
    // told to clear it, so without this line every secret the caller holds —
    // the runner's own API token, a provider key, the person's `SSH_AUTH_SOCK`
    // — was readable by a command the model wrote (lote 92). The variables the
    // jail is supposed to have are set explicitly afterwards, so clearing takes
    // nothing away.
    args.push("--clearenv".into());
    if let Some(bytes) = options.tmpfs_bytes {
        // `--size` applies to the tmpfs mounted right after it.
        args.push("--size".into());
        args.push(bytes.to_string());
    }
    args.extend(["--tmpfs", "/tmp", "--dir", "/run"].map(str::to_string));
    args
}

/// The read-only system tree a jail needs to be useful at all: binaries,
/// libraries, certificates, the loader's config and the DNS files.
fn bind_system_dirs(args: &mut Vec<String>) {
    bind_system_dirs_with(args, false)
}

/// [`bind_system_dirs`] for the agent's jail: asked for with `-try`, because a
/// `PATH` entry is often a folder a toolchain leaves behind — and one of them
/// gone by the time bwrap looks used to take the whole jail down with it
/// (lote 132). The runner's jail keeps the plain flags: nothing there is under
/// a person's `PATH` in a way that moves.
fn bind_system_dirs_try(args: &mut Vec<String>) {
    bind_system_dirs_with(args, true)
}

fn bind_system_dirs_with(args: &mut Vec<String>, try_binds: bool) {
    let flag = if try_binds {
        "--ro-bind-try"
    } else {
        "--ro-bind"
    };
    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt"] {
        if Path::new(path).exists() {
            args.extend([flag, path, path].map(str::to_string));
        }
    }
    if let Ok(path_value) = std::env::var("PATH") {
        for entry in path_value
            .split(':')
            .filter(|value| !value.trim().is_empty())
        {
            let entry_path = Path::new(entry);
            if entry_path.exists() {
                args.extend([flag, entry, entry].map(str::to_string));
            }
        }
    }
}

/// Cap the argv with the platform shell and the arguments it was given.
fn shell_invocation(mut args: Vec<String>, shell_args: &[String]) -> JailInvocation {
    let shell = match ShellKind::detect() {
        ShellKind::Bash => "bash",
        ShellKind::Pwsh => "pwsh",
        ShellKind::PowerShell => "powershell",
        ShellKind::Cmd => "cmd",
    };
    args.push(shell.to_string());
    args.extend(shell_args.iter().cloned());
    JailInvocation {
        program: "bwrap".into(),
        args,
    }
}

pub fn build_bwrap_command(
    command: &str,
    cwd: &Path,
    manifest: &WorkspaceManifest,
    scratch_home: &Path,
    scratch_tmp: &Path,
    profile: &str,
) -> std::process::Command {
    build_bwrap_command_with_options(
        command,
        cwd,
        manifest,
        scratch_home,
        scratch_tmp,
        profile,
        SandboxOptions::default(),
    )
}

/// P5 (lotes 105 and 105c): what the agent's own jail mounts when the session
/// runs in `auto`.
///
/// - `workspace`: the agent's folder, read-write. It is the only place a
///   command may leave a file.
/// - `home`: the person's home, mounted read-only: the toolchains
///   (`~/.cargo`, `~/.rustup`, `~/.bun`), `~/.config/git` and everything else
///   a build reads. `~/.blazer` is inside it, so it is read-only too.
/// - `hidden`: the places `guardrails` already protects — `~/.ssh`,
///   `~/.gnupg`, the credential stores. **Not mounted**: a directory is
///   covered with an empty tmpfs and a file with `/dev/null`.
/// - `extra_rw`: the folder a call explicitly asked to start in, when it is
///   not inside the workspace (`bash` takes a `cwd`).
///
/// The network stays shared: `auto` installs dependencies.
#[derive(Debug, Clone, Default)]
pub struct AgentJail {
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub hidden: Vec<PathBuf>,
    pub extra_rw: Vec<PathBuf>,
    /// Names of environment variables the person lets into the jail, each
    /// with the value the caller's own environment has for it. The value
    /// never travels anywhere but bwrap's argv — never on a card, never in
    /// the session record (decision of 13-12, tanda A5).
    pub pass_env: Vec<String>,
}

/// The variables no list and no request can ever pass into the jail: the
/// doors of the machine. A key agent (`SSH_AUTH_SOCK`) and a way to type or
/// draw into another window (`DISPLAY`, `WAYLAND_DISPLAY`, the session bus)
/// have nothing to do inside a cage, and asking for one of them is refused
/// before a card is ever shown (decision of 13-12, tanda A5).
pub const JAIL_ENV_DOORS: &[&str] = &[
    "SSH_AUTH_SOCK",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// The variables the jail itself sets once it is up. `--setenv` wins by
/// order, so letting one of these through a side list would rewire the
/// cage's own plumbing — `GIT_TERMINAL_PROMPT=0` and the `DBUS_…` that does
/// not exist are what make a remote order fail at once instead of hanging —
/// and they stay the jail's, not a list's. Published because the tool that
/// answers an agent's request needs the same answer: one of these is already
/// inside, and asking for it is not carded.
pub const JAIL_OWN_ENV_NAMES: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "TMPDIR",
    "TMP",
    "TEMP",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "USER",
    "LOGNAME",
    "SHELL",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GOMODCACHE",
    "GIT_TERMINAL_PROMPT",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "GH_PROMPT_DISABLED",
];

/// Whether `name` is a variable name a shell would accept: a letter or an
/// underscore first, then letters, digits and underscores, and nothing else.
/// Everything else is refused before it can reach a card.
pub fn valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A place the person may open to the jail read-write, beyond the workspace.
///
/// Lote 226 — the shared lock `cargo-safe` takes lives outside the project, and
/// inside the cage `~` is read-only, so `flock` failed and nothing compiled.
/// The list is the person's, written in `[sandbox] writable_paths`; this is the
/// one rule its entries are read through, and it is deliberately narrow:
///
/// - an absolute path, never `~` or `~/…` (a home-relative spelling would open
///   the whole home by accident), never `/`, never one with `..`;
/// - never a key store or a key: `.ssh`, `.gnupg`, `.password-store`, the
///   credential `auth.json`s, a private key or a certificate bundle.
///
/// `None` means "not a path this list may name", and the caller drops it.
pub fn valid_jail_writable_path(raw: &str) -> Option<std::path::PathBuf> {
    use std::path::Component;
    let text = raw.trim();
    if text.is_empty() || text.starts_with('~') {
        return None;
    }
    let path = std::path::PathBuf::from(text);
    if !path.is_absolute() {
        return None;
    }
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::RootDir)) {
        return None;
    }
    if components.next().is_none() {
        // `/` itself.
        return None;
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    if looks_like_a_key(&path) {
        return None;
    }
    Some(path)
}

/// Whether this path is, or is inside, something the jail must keep shut.
///
/// The names are matched by component and by file name, never by substring: a
/// project folder called `keysmith` is not a key store.
fn looks_like_a_key(path: &std::path::Path) -> bool {
    use std::path::Component;
    let mut names: Vec<String> = Vec::new();
    for component in path.components() {
        if let Component::Normal(name) = component {
            names.push(name.to_string_lossy().to_ascii_lowercase());
        }
    }
    let Some(file_name) = names.last() else {
        return true;
    };
    if names.iter().any(|name| {
        matches!(
            name.as_str(),
            ".ssh" | ".gnupg" | ".password-store" | ".aws" | ".kube" | ".docker"
        )
    }) {
        return true;
    }
    // `~/.blazer/auth.json`, `~/.codex/auth.json`: a credential, whatever the
    // folder around it is called.
    if file_name == "auth.json" {
        return true;
    }
    if file_name == "id_rsa"
        || file_name == "id_ed25519"
        || file_name == "id_ecdsa"
        || file_name == "id_dsa"
        || file_name == ".netrc"
        || file_name == ".pgpass"
    {
        return true;
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(extension.as_str(), "pem" | "key" | "p12" | "pfx" | "kdbx")
}

/// The `pass_env` list of a jail, as the `(name, value)` pairs bwrap wants.
///
/// Pure on purpose: the value is looked up through `lookup`, so a test pins
/// the rule without touching the process environment. The rule: a name the
/// person listed passes with its value when there is one (a variable that is
/// unset or blank outside has nothing to pass), each name once, and the doors
/// plus the jail's own variables never pass — not because the list is
/// checked for them, but because no list is allowed to open them.
pub fn pass_env_pairs(
    list: &[String],
    lookup: impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for raw in list {
        let name = raw.trim();
        if name.is_empty()
            || JAIL_ENV_DOORS.contains(&name)
            || JAIL_OWN_ENV_NAMES.contains(&name)
            || out.iter().any(|(kept, _)| kept == name)
        {
            continue;
        }
        if let Some(value) = lookup(name).filter(|value| !value.trim().is_empty()) {
            out.push((name.to_string(), value));
        }
    }
    out
}

/// Which store a cache entry hangs from. Three of them are folders the person
/// may move (`CARGO_HOME`, `RUSTUP_HOME`, `GOMODCACHE`); the rest live straight
/// under the home.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheStore {
    Home,
    Cargo,
    Rustup,
    GoModCache,
}

/// The toolchain caches `auto` may write, as one list (lote 105b).
///
/// The home is read-only by decision: it is the person's work, their settings
/// and, next to it, their keys. A cache is not that. It is data a tool rebuilds
/// with one command — `cargo` re-downloads, `bun` re-extracts — and without a
/// writable one, an `auto` turn cannot add a dependency at all:
/// `cargo` failed with `Read-only file system` and `bun install` with
/// `Unexpected accessing temporary directory`. So this list, and nothing else,
/// is mounted read-write on top of the read-only home.
///
/// One list, in one place: what a command may write outside the folder is
/// decided here and nowhere else. A cache that is not on this machine is not
/// mounted and **not created** — a folder only a tool would make is the tool's
/// business.
const AGENT_JAIL_CACHES: &[(CacheStore, &str)] = &[
    // cargo: downloaded sources, git dependencies, and the download lock, which
    // is a file and is opened read-write on every build.
    (CacheStore::Cargo, "registry"),
    (CacheStore::Cargo, "git"),
    (CacheStore::Cargo, ".package-cache"),
    (CacheStore::Home, ".bun/install/cache"),
    (CacheStore::Home, ".npm"),
    (CacheStore::Home, ".cache/pip"),
    (CacheStore::Home, ".cache/uv"),
    (CacheStore::GoModCache, ""),
    // rustup: the toolchain tarballs and the scratch space of an install.
    (CacheStore::Rustup, "downloads"),
    (CacheStore::Rustup, "tmp"),
];

/// The writable caches of this home, ready to mount.
///
/// Each entry is the path bwrap can mount: the real one, symlinks resolved,
/// because bwrap refuses to mount on a symlink destination (`Can't mount on
/// symlink destination`) and one such cache would take the whole jail down —
/// the command would run with no jail at all. Resolving keeps a `~/.npm` that
/// points at another disk working: the mount lands on the target, and the
/// symlink inside the read-only home reaches it.
///
/// A cache that does not exist is dropped, not created.
pub fn agent_jail_caches(home: &Path) -> Vec<PathBuf> {
    let cargo = store_in_home(home, std::env::var("CARGO_HOME").ok().as_deref(), ".cargo");
    let rustup = store_in_home(
        home,
        std::env::var("RUSTUP_HOME").ok().as_deref(),
        ".rustup",
    );
    let go = store_in_home(
        home,
        std::env::var("GOMODCACHE").ok().as_deref(),
        "go/pkg/mod",
    );
    agent_jail_caches_with(home, &cargo, &rustup, &go)
}

/// `agent_jail_caches` with the three stores given. Pure, so the test pins the
/// list without touching the process environment.
fn agent_jail_caches_with(
    home: &Path,
    cargo: &Path,
    rustup: &Path,
    go_mod_cache: &Path,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for (store, rest) in AGENT_JAIL_CACHES {
        let base = match store {
            CacheStore::Home => home,
            CacheStore::Cargo => cargo,
            CacheStore::Rustup => rustup,
            CacheStore::GoModCache => go_mod_cache,
        };
        let path = base.join(rest);
        if !path.exists() {
            continue;
        }
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// A store the person moved (`CARGO_HOME`, `RUSTUP_HOME`, `GOMODCACHE`), but
/// only when it stays inside the home: the jail mounts the home, so a store
/// somewhere else is a folder the command would not see, and the variable that
/// points at it is not passed either. Empty and missing both mean the default.
fn store_in_home(home: &Path, raw: Option<&str>, fallback: &str) -> PathBuf {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.starts_with(home))
        .unwrap_or_else(|| home.join(fallback))
}

/// The agent's `auto` jail (lotes 105 and 105c): the same preamble as the
/// workspace jail, then the home read-only, the hidden places left out, the
/// caches writable, and the workspace writable.
///
/// **Two kinds of mount, and only two** (lote 132). The folder the command
/// works in and the one it starts in are the ones a jail cannot do without:
/// they are checked here and their absence is a sentence naming the folder,
/// because bwrap's own answer (`Can't find source path …`, `Can't chdir to …`)
/// says nothing about which of twenty mounts went wrong — and a person read it
/// as "bash did not start". Everything else — the home, the caches, the extra
/// folders, the `PATH` entries — is optional and asked for with `-try`, so
/// bwrap itself skips what is gone. That is not the same instant as the check:
/// another thread of this process may be restoring `HOME` and deleting the
/// folder it pointed at between this call and bwrap's look at the filesystem,
/// and one vanished mount used to take the whole jail down with it.
///
/// The environment says there is no session bus and no terminal, so a remote
/// order inside it fails at once instead of waiting for a keyring it cannot
/// reach (`GIT_TERMINAL_PROMPT`, `GIT_ASKPASS`, `DBUS_SESSION_BUS_ADDRESS`).
///
/// `shell_args` are the arguments for the shell binary (`-lc <command>` for
/// the bash tool, `--norc --noprofile` for an interactive supershell).
/// `cwd` is where it starts; it has to be inside something mounted.
pub fn build_agent_jail(
    shell_args: &[String],
    cwd: &Path,
    jail: &AgentJail,
) -> anyhow::Result<JailInvocation> {
    if !jail.workspace.is_dir() {
        return Err(missing_folder(
            "the agent's folder",
            &jail.workspace,
            "Start the agent again in a folder that is there.",
        ));
    }
    if !cwd.is_dir() {
        return Err(missing_folder(
            "the folder the command asked to start in",
            cwd,
            "Run the command from a folder that is there, or leave `cwd` out to start in the \
             agent's folder.",
        ));
    }
    let options = SandboxOptions::default();
    let mut args = jail_preamble(&options);
    bind_system_dirs_try(&mut args);
    // The person's home, read-only. Binding it as a whole (instead of binding
    // each entry) is what makes `~` read-only: an entry-by-entry bind leaves
    // `~` itself in the jail's writable root tmpfs, where a command could
    // create `~/fuera.txt` and never notice it was writing to nothing.
    if jail.home.is_dir() {
        let home = jail.home.to_string_lossy().into_owned();
        args.extend(["--ro-bind-try", &home, &home].map(str::to_string));
        // What the guardrails protect is not visible: `~/.ssh` and `~/.gnupg`
        // become empty directories, `~/.blazer/auth.json` becomes /dev/null.
        for path in &jail.hidden {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            let path = path.to_string_lossy().into_owned();
            if meta.is_dir() {
                args.extend(["--tmpfs".to_string(), path]);
            } else {
                args.extend(["--ro-bind".to_string(), "/dev/null".into(), path]);
            }
        }
    }
    // The toolchain caches, read-write on top of the read-only home (lote
    // 105b): without them `cargo` cannot add a dependency and `bun install`
    // cannot start. Before the workspace, so a folder that happens to live
    // inside a cache is still the folder that wins.
    for cache in agent_jail_caches(&jail.home) {
        let cache = cache.to_string_lossy().into_owned();
        args.extend(["--bind-try", &cache, &cache].map(str::to_string));
    }
    let workspace = jail.workspace.to_string_lossy().into_owned();
    args.extend(["--bind", &workspace, &workspace].map(str::to_string));
    for path in &jail.extra_rw {
        // A folder a call starts in, and a file the person opened (a shared
        // lock is a file): both are mounted the same way, and `-try` leaves a
        // path that is gone to bwrap instead of taking the jail down.
        if path.exists() {
            let path = path.to_string_lossy().into_owned();
            args.extend(["--bind-try", &path, &path].map(str::to_string));
        }
    }
    let mut env: Vec<(String, String)> = vec![
        ("PATH".into(), sanitized_path_value()),
        ("HOME".into(), jail.home.to_string_lossy().into_owned()),
        (
            "LANG".into(),
            std::env::var("LANG")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".into()),
        ),
        ("TMPDIR".into(), "/tmp".into()),
        ("TMP".into(), "/tmp".into()),
        ("TEMP".into(), "/tmp".into()),
    ];
    // Carried through because a build reads them and nothing else would tell
    // the command where its toolchain lives. Only when they point at something
    // the jail actually mounts, or the command would chase a path that is not
    // there. Deliberately NOT carried: `SSH_AUTH_SOCK` (a socket to the
    // person's keys), `DISPLAY`/`WAYLAND_DISPLAY` (a way to type into another
    // window), `DBUS_SESSION_BUS_ADDRESS` and every `BLAZER_*` variable (the
    // caller's own tokens).
    for name in ["LC_ALL", "LC_CTYPE", "TERM", "USER", "LOGNAME", "SHELL"] {
        if let Ok(value) = std::env::var(name) {
            if !value.trim().is_empty() {
                env.push((name.to_string(), value));
            }
        }
    }
    for name in ["CARGO_HOME", "RUSTUP_HOME", "GOMODCACHE"] {
        if let Ok(value) = std::env::var(name) {
            if Path::new(&value).starts_with(&jail.home) || Path::new(&value).starts_with(&jail.workspace) {
                env.push((name.to_string(), value));
            }
        }
    }
    // A remote order inside the jail has no credentials to find and no way to
    // ask for them, and it used to find that out by hanging (§11 of the 105
    // report): `gh`'s credential helper waits for a session bus that the jail
    // does not mount, and D-Bus autolaunch waits instead of failing. So the
    // jail says, plainly, that there is no bus and no terminal — measured, each
    // one: with no bus the helper fails in 58 ms, and the other three keep a
    // fallback from opening a window or a prompt that has nobody behind it.
    for (name, value) in [
        // Never ask on a terminal: there is none.
        ("GIT_TERMINAL_PROMPT", "0"),
        // No graphical helper either; both die at once instead of waiting.
        ("GIT_ASKPASS", "/bin/false"),
        ("SSH_ASKPASS", "/bin/false"),
        // No keyring: point the bus at a socket that does not exist, so
        // discovering it fails instead of hanging.
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent"),
        // And gh does not prompt for anything.
        ("GH_PROMPT_DISABLED", "1"),
    ] {
        env.push((name.to_string(), value.to_string()));
    }
    // The person's own list, and the variables the agent asked for and was
    // given (decision of 13-12, tanda A5): each with the value this process
    // has for it, and the doors never. `pass_env_pairs` owns the rule.
    for (name, value) in pass_env_pairs(&jail.pass_env, |name| std::env::var(name).ok()) {
        env.push((name, value));
    }
    for (name, value) in env {
        args.extend(["--setenv".to_string(), name, value]);
    }
    args.push("--chdir".into());
    args.push(cwd.to_string_lossy().into_owned());
    Ok(shell_invocation(args, shell_args))
}

/// What a call gets when the jail cannot start in the folder it was given: the
/// folder, and what to do about it. `bwrap`'s own text, on its own, is what
/// made a missing folder look like "bash did not start" (lote 132).
fn missing_folder(what: &str, path: &Path, advice: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "the jail did not start: {what} {} does not exist any more. {advice} \
         (bwrap cannot mount what is gone.)",
        path.display()
    )
}

/// The way out a workspace command is told about, when the runner has one: in a
/// network with no route outside, the proxy is not a preference. Each tool
/// reads its own spelling, so both are set; Node only looks when asked to.
fn proxy_env(get: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut env = Vec::new();
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"] {
        let lower = name.to_ascii_lowercase();
        let value = get(name)
            .or_else(|| get(&lower))
            .filter(|value| !value.trim().is_empty());
        if let Some(value) = value {
            env.push((name.to_string(), value.clone()));
            env.push((lower, value));
        }
    }
    if !env.is_empty() {
        env.push(("NODE_USE_ENV_PROXY".into(), "1".into()));
    }
    env
}

pub fn build_bwrap_command_with_options(
    command: &str,
    cwd: &Path,
    manifest: &WorkspaceManifest,
    scratch_home: &Path,
    scratch_tmp: &Path,
    profile: &str,
    options: SandboxOptions,
) -> std::process::Command {
    let mut args = jail_preamble(&options);
    bind_system_dirs(&mut args);

    // repo/ holds git clones (rw). It is a first-class workspace dir per the
    // web-workspaces design, and the runner's clone target — without this bind
    // `git clone` into repo/ and `--chdir repo/<name>` both fail because the
    // directory simply does not exist inside the jail's mount namespace. Bind it
    // only when present (the runner always creates it; the local core path may
    // not), exactly like the optional system dirs above.
    if let Some(repo_dir) = &manifest.repo_dir {
        if repo_dir.exists() {
            args.extend(["--bind".to_string(), pair(&repo_dir), pair(&repo_dir)]);
        }
    }

    let mut bind = |flag: &str, dir: &Path| {
        args.extend([flag.to_string(), pair(dir), pair(dir)]);
    };
    bind("--ro-bind", &manifest.attachments_dir);
    bind("--bind", &manifest.artifacts_dir);
    bind("--bind", &manifest.scratch_dir);
    bind("--bind", &manifest.logs_dir);
    args.extend(["--chdir".to_string(), pair(cwd)]);
    let envs: Vec<(&str, String)> = vec![
        ("PATH", sanitized_path_value()),
        (
            "LANG",
            std::env::var("LANG")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".into()),
        ),
        ("HOME", pair(scratch_home)),
        ("TMPDIR", pair(scratch_tmp)),
        ("TMP", pair(scratch_tmp)),
        ("TEMP", pair(scratch_tmp)),
        ("BLAZER_WORKSPACE_ROOT", pair(&manifest.workspace_root)),
        ("BLAZER_ATTACHMENTS_DIR", pair(&manifest.attachments_dir)),
        ("BLAZER_ARTIFACTS_DIR", pair(&manifest.artifacts_dir)),
        ("BLAZER_SCRATCH_DIR", pair(&manifest.scratch_dir)),
        ("BLAZER_LOGS_DIR", pair(&manifest.logs_dir)),
        ("BLAZER_WORKSPACE_EXEC_PROFILE", profile.to_string()),
    ];
    for (name, value) in envs {
        args.extend(["--setenv".to_string(), name.to_string(), value]);
    }
    if !options.no_net {
        for (name, value) in proxy_env(|name| std::env::var(name).ok()) {
            args.extend(["--setenv".to_string(), name, value]);
        }
    }

    // seccomp filter: best-effort; on unless BLAZER_RUNNER_SECCOMP says no,
    // and forced by the snippet profile whatever the env says.
    #[cfg(target_os = "linux")]
    {
        let fd = if options.force_seccomp {
            create_seccomp_fd_inner()
        } else {
            create_seccomp_fd()
        };
        if let Some(fd) = fd {
            args.extend(["--seccomp".to_string(), fd.to_string()]);
        }
    }

    let shell_args = match ShellKind::detect() {
        ShellKind::Pwsh => vec![
            "-NoProfile".to_string(),
            "-NonInteractive".into(),
            "-Command".into(),
            command.to_string(),
        ],
        ShellKind::PowerShell => vec![
            "-NoProfile".to_string(),
            "-NonInteractive".into(),
            "-Command".into(),
            command.to_string(),
        ],
        ShellKind::Bash => vec!["-lc".to_string(), command.to_string()],
        ShellKind::Cmd => vec!["/C".to_string(), command.to_string()],
    };
    shell_invocation(args, &shell_args).into_std_command()
}

/// A path as a bwrap argument.
fn pair(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn sanitized_path_value() -> String {
    std::env::var("PATH")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into())
}

/// Build a seccomp BPF filter that denies dangerous syscalls while allowing
/// everything else. Returns the compiled BPF program bytes, or an error if
/// compilation fails.
#[cfg(target_os = "linux")]
pub fn build_seccomp_filter() -> anyhow::Result<Vec<u8>> {
    // JSON format: top-level map of filter_name -> filter_def.
    // default_action = Allow (permit everything by default)
    // match_action = KillThread (deny the listed syscalls)
    let deny_syscalls = [
        "mount",
        "umount2",
        "ptrace",
        "kexec_load",
        "init_module",
        "finit_module",
        "delete_module",
        "reboot",
        "swapon",
        "swapoff",
        "pivot_root",
        "setns",
        "unshare",
        "bpf",
        "perf_event_open",
    ];

    let rules: Vec<serde_json::Value> = deny_syscalls
        .iter()
        .map(|name| {
            serde_json::json!({
                "syscall": name,
            })
        })
        .collect();

    let json_filter = serde_json::json!({
        "default": {
            "default_action": "allow",
            "match_action": "kill_thread",
            "filter": rules
        }
    });

    let reader = std::io::Cursor::new(serde_json::to_vec(&json_filter)?);
    let bpf_map = seccompiler::compile_from_json(reader, seccompiler::TargetArch::x86_64)?;

    // We only defined one filter under the "default" key; extract it.
    let bpf = bpf_map
        .get("default")
        .ok_or_else(|| anyhow::anyhow!("seccomp: 'default' filter key not found"))?;

    // Serialize the BPF program to raw bytes (sock_ins).
    // The BpfProgram is a Vec<sock_filter>, and bwrap expects raw bytes.
    Ok(unsafe {
        std::slice::from_raw_parts(
            bpf.as_ptr() as *const u8,
            bpf.len() * std::mem::size_of::<seccompiler::sock_filter>(),
        )
        .to_vec()
    })
}

/// The filter's switch. On unless an operator says
/// `BLAZER_RUNNER_SECCOMP=0` (or `false`) on purpose: the filter is the only
/// thing narrowing the syscalls a model-authored command can make, and a
/// missing variable must not be what removes it.
fn seccomp_enabled_from(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(str::trim),
        Some(value) if value == "0" || value.eq_ignore_ascii_case("false")
    )
}

/// Attempt to create a memfd containing the seccomp BPF program and return
/// its file descriptor. Returns None if seccomp setup fails (best-effort).
/// Gated on BLAZER_RUNNER_SECCOMP, on by default;
/// `create_seccomp_fd_inner` skips the gate.
#[cfg(target_os = "linux")]
pub fn create_seccomp_fd() -> Option<i32> {
    if !seccomp_enabled_from(std::env::var("BLAZER_RUNNER_SECCOMP").ok().as_deref()) {
        return None;
    }
    create_seccomp_fd_inner()
}

/// The ungated half of `create_seccomp_fd`: compiles the existing filter and
/// hands bwrap a memfd with the BPF program. Best-effort: any failure logs a
/// warning and yields None (the jail still runs, just without the filter).
#[cfg(target_os = "linux")]
pub fn create_seccomp_fd_inner() -> Option<i32> {
    let bpf_bytes = match build_seccomp_filter() {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(
                "seccomp filter compilation failed, continuing without: {}",
                e
            );
            return None;
        }
    };

    // Create a memfd and write the BPF program
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::FromRawFd;
        let fd = unsafe { libc::memfd_create(c"blazer-seccomp".as_ptr(), 0) };
        if fd < 0 {
            tracing::warn!("memfd_create failed, continuing without seccomp");
            return None;
        }
        let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
        if let Err(e) = std::io::Write::write_all(&mut file, &bpf_bytes) {
            tracing::warn!("Failed to write seccomp BPF to memfd: {}", e);
            return None;
        }
        // bwrap reads the filter from the fd's CURRENT offset: rewind after
        // the write or it reads zero bytes and prctl(PR_SET_SECCOMP) fails
        // with EINVAL. This bug made the whole filter a no-op from day one —
        // invisible because the only test compiled the filter without ever
        // handing it to bwrap. (Regression test: tests/seccomp_bwrap.rs.)
        if unsafe { libc::lseek(fd, 0, libc::SEEK_SET) } != 0 {
            tracing::warn!("Failed to rewind seccomp memfd");
            return None;
        }
        // Leak the fd so it survives; bwrap will read it via --seccomp
        let raw_fd = std::os::unix::io::IntoRawFd::into_raw_fd(file);
        Some(raw_fd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(root: &Path) -> WorkspaceManifest {
        WorkspaceManifest {
            surface: Some("web".into()),
            workspace_root: root.to_path_buf(),
            repo_dir: Some(root.join("repo")),
            attachments_dir: root.join("attachments"),
            artifacts_dir: root.join("artifacts"),
            scratch_dir: root.join("scratch"),
            logs_dir: root.join("logs"),
        }
    }

    // Linux only: bwrap is Linux's jail. `bubblewrap_supported()` answers false
    // everywhere else and `workspace_exec` runs the platform's own shell, so on
    // Windows there is no argv to inspect — and the read-only system binds
    // (`/usr`, `/bin`, /etc) do not exist there to be listed (lote 130).
    #[cfg(target_os = "linux")]
    #[test]
    fn bwrap_binds_only_workspace_dirs_rw() {
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let cmd = build_bwrap_command(
            "echo hi",
            &root.join("scratch"),
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
        );
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into()).collect();
        // System is read-only; workspace dirs are read-write.
        assert!(args
            .windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == "/usr"));
        assert!(args
            .windows(3)
            .any(|w| w[0] == "--bind" && w[1] == root.join("scratch").to_string_lossy()));
        // Never a parent bind that would expose the whole volume.
        assert!(!args
            .windows(2)
            .any(|w| w[0] == "--bind" && w[1] == "/workspaces"));
    }

    /// bwrap hands its own environment to the jailed process unless the jail
    /// clears it. The runner's environment carries `BLAZER_RUNNER_TOKEN` and,
    /// depending on the deployment, provider keys — none of which a command the
    /// model wrote may read (lote 92). `--clearenv` has to come BEFORE the
    /// first `--setenv`: bwrap applies its options in order, so a later clear
    /// would wipe the very variables the jail needs.
    #[test]
    fn the_jail_clears_the_environment_before_setting_its_own() {
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let cmd = build_bwrap_command(
            "env",
            &root.join("scratch"),
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
        );
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into()).collect();
        let clear = args
            .iter()
            .position(|a| a == "--clearenv")
            .unwrap_or_else(|| panic!("the jail must clear the environment; args: {args:?}"));
        let first_setenv = args
            .iter()
            .position(|a| a == "--setenv")
            .unwrap_or_else(|| panic!("the jail sets its own variables; args: {args:?}"));
        assert!(
            clear < first_setenv,
            "--clearenv must precede the first --setenv; args: {args:?}"
        );
        // Everything the jail is supposed to have is set explicitly, so a
        // cleared environment takes nothing away that a command needs.
        for name in [
            "PATH",
            "HOME",
            "TMPDIR",
            "BLAZER_WORKSPACE_ROOT",
            "BLAZER_SCRATCH_DIR",
        ] {
            assert!(
                args.windows(2).any(|w| w[0] == "--setenv" && w[1] == name),
                "{name} must be set by the jail, not inherited; args: {args:?}"
            );
        }
    }

    #[test]
    fn bwrap_binds_repo_dir_rw_when_present() {
        // The repo/ dir must be bound rw so `git clone` into it and `--chdir
        // repo/...` work inside the jail. We create it on disk because the
        // builder only binds repo when the source path exists (bwrap --bind
        // fails on a missing source).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let m = manifest(&root);
        let cmd = build_bwrap_command(
            "git clone x",
            &repo,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "git_lab",
        );
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into()).collect();
        assert!(
            args.windows(3)
                .any(|w| w[0] == "--bind" && w[1] == repo.to_string_lossy()),
            "repo/ should be bound rw into the jail; args were: {args:?}"
        );
    }

    #[test]
    fn within_check_rejects_parent_escape() {
        let root = Path::new("/workspaces/abc");
        assert!(path_is_within(&root.join("repo/x"), root));
        assert!(!path_is_within(Path::new("/workspaces/abc/../def"), root));
    }

    #[cfg(unix)]
    #[test]
    fn within_check_resolves_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // Create a symlink inside root that points to /etc
        let link = root.join("escape");
        std::os::unix::fs::symlink("/etc", &link).unwrap();
        // Lexically the link is inside root, but after resolution it escapes
        assert!(
            !path_is_within(&link, root),
            "symlink pointing outside root must be rejected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn within_check_allows_symlinks_staying_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let subdir = root.join("sub");
        std::fs::create_dir(&subdir).unwrap();
        let target = subdir.join("target.txt");
        std::fs::write(&target, "hello").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            path_is_within(&link, root),
            "symlink staying inside root should be allowed"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn seccomp_filter_compiles() {
        let result = build_seccomp_filter();
        assert!(
            result.is_ok(),
            "seccomp filter should compile successfully: {:?}",
            result.err()
        );
        let bpf = result.unwrap();
        assert!(!bpf.is_empty(), "BPF program should not be empty");
    }

    // --- Snippet profile options (runner de snippets: sin red, tmpfs con tope,
    //     seccomp forzado). Los tests inspeccionan los flags REALES del comando,
    //     no que "se llamó a una función". ---

    fn args_of(cmd: &std::process::Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    /// El perfil de por defecto sigue compartiendo red (npm/pip/cargo la
    /// necesitan) pero ya NO deja `/tmp` sin tope: un tmpfs sin `--size` crece
    /// hasta la mitad de la RAM y un build desbocado se lleva la máquina.
    #[test]
    fn default_profile_keeps_shared_net_and_sizes_tmp() {
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let cmd = build_bwrap_command(
            "echo hi",
            &root,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
        );
        let args = args_of(&cmd);
        assert!(args.iter().any(|a| a == "--share-net"));
        assert!(!args.iter().any(|a| a == "--unshare-net"));
        let size_at = args.iter().position(|a| a == "--size");
        let tmpfs_at = args.iter().position(|a| a == "--tmpfs");
        assert!(
            matches!(size_at, Some(i) if args.get(i + 1).map(String::as_str)
                == Some(DEFAULT_TMPFS_BYTES.to_string().as_str()))
                && matches!(tmpfs_at, Some(t) if size_at.map(|i| i + 2) == Some(t)),
            "--size {DEFAULT_TMPFS_BYTES} must precede --tmpfs, got: {args:?}"
        );
    }

    /// Seccomp viene ENCENDIDO: el filtro es on por defecto y sólo un «no»
    /// explícito lo quita.
    #[test]
    fn seccomp_gate_is_on_by_default() {
        assert!(seccomp_enabled_from(None));
        assert!(!seccomp_enabled_from(Some("0")));
        assert!(!seccomp_enabled_from(Some("false")));
        assert!(!seccomp_enabled_from(Some("FALSE")));
        assert!(seccomp_enabled_from(Some("1")));
        assert!(seccomp_enabled_from(Some("true")));
        // Una errata no apaga el filtro.
        assert!(seccomp_enabled_from(Some("")));
        assert!(seccomp_enabled_from(Some("no")));
    }

    /// El tope de `/tmp` es el valor por defecto, se puede fijar a mano y se
    /// puede quitar a propósito con `0`.
    #[test]
    fn the_tmp_ceiling_is_on_by_default() {
        assert_eq!(tmpfs_bytes_from(None), Some(DEFAULT_TMPFS_BYTES));
        assert_eq!(tmpfs_bytes_from(Some("0")), None);
        assert_eq!(tmpfs_bytes_from(Some("64")), Some(64 * 1024 * 1024));
        // Basura: el valor por defecto, nunca «sin tope».
        assert_eq!(tmpfs_bytes_from(Some("lots")), Some(DEFAULT_TMPFS_BYTES));
        assert_eq!(
            SandboxOptions::default().tmpfs_bytes,
            Some(DEFAULT_TMPFS_BYTES)
        );
    }

    #[test]
    fn snippet_options_drop_network_size_the_tmpfs_and_force_seccomp() {
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let cmd = build_bwrap_command_with_options(
            "echo hi",
            &root,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "snippet",
            SandboxOptions {
                no_net: true,
                tmpfs_bytes: Some(64 * 1024 * 1024),
                force_seccomp: true,
            },
        );
        let args = args_of(&cmd);
        assert!(
            args.iter().any(|a| a == "--unshare-net"),
            "snippet jail must unshare the network namespace"
        );
        assert!(
            !args.iter().any(|a| a == "--share-net"),
            "snippet jail must NOT share the host network"
        );
        let size_at = args.iter().position(|a| a == "--size");
        let tmpfs_at = args.iter().position(|a| a == "--tmpfs");
        assert!(
            matches!(size_at, Some(i) if args.get(i + 1).map(String::as_str) == Some("67108864"))
                && matches!(tmpfs_at, Some(t) if size_at.map(|i| i + 2) == Some(t)),
            "--size 67108864 must immediately precede --tmpfs, got: {args:?}"
        );
        #[cfg(target_os = "linux")]
        assert!(
            args.iter().any(|a| a == "--seccomp"),
            "force_seccomp must attach the existing seccomp filter regardless of the env gate"
        );
    }

    #[test]
    fn snippet_options_default_is_identical_to_legacy_builder() {
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let legacy = args_of(&build_bwrap_command(
            "echo hi",
            &root,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
        ));
        let via_options = args_of(&build_bwrap_command_with_options(
            "echo hi",
            &root,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
            SandboxOptions::default(),
        ));
        // seccomp may or may not attach depending on the env gate; compare the
        // args with any --seccomp <fd> pair removed from both.
        fn without_seccomp(args: Vec<String>) -> Vec<String> {
            let mut out = Vec::new();
            let mut skip = false;
            for a in args {
                if skip {
                    skip = false;
                    continue;
                }
                if a == "--seccomp" {
                    skip = true;
                    continue;
                }
                out.push(a);
            }
            out
        }
        assert_eq!(without_seccomp(legacy), without_seccomp(via_options));
    }

    // --- P5 (lote 105): the agent's own jail, the one `auto` runs in ----- //
    //
    // The person's home is read-only, the agent's folder is read-write, `/tmp`
    // belongs to the jail, the keys are not there, and the network stays open.

    /// Decision of 13-12 (tanda A5, lote 105): the person's own list of
    /// variables the jail lets through, plus the one the agent may ask for.
    /// What exists outside passes with its value; what does not, does not;
    /// the four doors never pass, and neither does a variable the jail
    /// itself sets — the cage's plumbing is not rewired through a side door.
    #[test]
    fn the_persons_env_list_passes_only_what_exists_and_never_the_doors() {
        let lookup = |name: &str| -> Option<String> {
            match name {
                "GH_TOKEN" => Some("ghp_secreto".into()),
                "MY_API_KEY" => Some("sk_1".into()),
                "BLANK" => Some("   ".into()),
                _ => None,
            }
        };
        let list = [
            "GH_TOKEN",
            "NOT_THERE",
            "BLANK",
            "  GH_TOKEN  ",
            "GH_TOKEN",
            "SSH_AUTH_SOCK",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "PATH",
            "GH_PROMPT_DISABLED",
        ]
        .map(|name| name.to_string());
        let passed = pass_env_pairs(&list, &lookup);
        assert_eq!(
            passed,
            vec![("GH_TOKEN".to_string(), "ghp_secreto".to_string())],
            "one value for the variable that exists, and nothing else: {passed:?}"
        );
    }

    /// A variable name is what a shell would accept: a letter or underscore
    /// first, letters, digits and underscores after, and nothing else. A
    /// name that is not one is refused before it ever reaches a card.
    #[test]
    fn an_env_name_is_checked_like_a_shell_would() {
        for good in ["GH_TOKEN", "A", "_x9", "MI_CLAVE"] {
            assert!(valid_env_name(good), "{good} is a name");
        }
        for bad in ["", "9X", "A-B", "A B", "A=B", "$(x)", "a.b"] {
            assert!(!valid_env_name(bad), "{bad:?} is not a name");
        }
    }

    /// A home + workspace on disk, with the few things the jail has to tell
    /// apart: a readable toolchain, a key folder and a credential store.
    fn agent_fixture(root: &Path) -> AgentJail {
        let home = root.join("home");
        let workspace = root.join("ws");
        std::fs::create_dir_all(home.join(".cargo")).unwrap();
        std::fs::write(home.join(".cargo/env"), b"#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(home.join(".ssh/id_rsa"), b"PRIVATE").unwrap();
        std::fs::create_dir_all(home.join(".blazer")).unwrap();
        std::fs::write(home.join(".blazer/auth.json"), b"{\"key\":\"x\"}").unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        AgentJail {
            hidden: vec![home.join(".ssh"), home.join(".blazer/auth.json")],
            home,
            workspace,
            extra_rw: Vec::new(),
            pass_env: Vec::new(),
        }
    }

    fn agent_args(jail: &AgentJail) -> Vec<String> {
        let shell = vec!["-lc".to_string(), "echo hi".to_string()];
        build_agent_jail(&shell, &jail.workspace, jail)
            .expect("the fixture jail starts in a folder that is there")
            .args
    }

    fn pairs_of<'a>(args: &'a [String], flag: &str) -> Vec<(&'a str, &'a str)> {
        args.windows(3)
            .filter(|w| w[0] == flag)
            .map(|w| (w[1].as_str(), w[2].as_str()))
            .collect()
    }

    /// Every pair of a bind flag **and its `-try` twin**: since lote 132 the
    /// optional mounts are asked for with `-try`, so a folder that goes away
    /// before bwrap looks at it is skipped instead of taking the jail down. It
    /// is the same mount, and these guards read it as one.
    fn binds_of<'a>(args: &'a [String], flag: &str) -> Vec<(&'a str, &'a str)> {
        let mut out = pairs_of(args, flag);
        out.extend(pairs_of(args, &format!("{flag}-try")));
        out
    }

    #[test]
    fn the_agent_jail_reads_the_home_and_writes_only_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let args = agent_args(&jail);
        let home = jail.home.to_string_lossy().into_owned();
        let workspace = jail.workspace.to_string_lossy().into_owned();

        assert!(
            binds_of(&args, "--ro-bind").contains(&(home.as_str(), home.as_str())),
            "the home must be mounted read-only; args: {args:?}"
        );
        assert!(
            binds_of(&args, "--bind").contains(&(workspace.as_str(), workspace.as_str())),
            "the agent's folder must be mounted read-write; args: {args:?}"
        );
        // Nothing else is writable: every `--bind` is the folder or an explicit
        // extra, never a parent that would open the whole home.
        for (source, _) in binds_of(&args, "--bind") {
            assert!(
                source == workspace || jail.extra_rw.iter().any(|p| p.to_str() == Some(source)),
                "{source} must not be writable in the jail; args: {args:?}"
            );
        }
        assert!(
            args.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == "/tmp"),
            "the jail gets its own /tmp; args: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--chdir" && w[1] == workspace),
            "the command starts in the folder; args: {args:?}"
        );
    }

    #[test]
    fn the_agent_jail_does_not_mount_the_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let args = agent_args(&jail);
        let ssh = jail.home.join(".ssh").to_string_lossy().into_owned();
        let store = jail.home.join(".blazer/auth.json").to_string_lossy().into_owned();

        // `~/.ssh` is covered with an empty tmpfs: no key is reachable through
        // any bind, and the folder itself is not a source of anything.
        assert!(
            args.windows(2).any(|w| w[0] == "--tmpfs" && w[1] == ssh),
            "~/.ssh must be masked with an empty tmpfs; args: {args:?}"
        );
        assert!(
            !binds_of(&args, "--ro-bind")
                .iter()
                .any(|(_, dest)| *dest == ssh),
            "~/.ssh must never be a bind destination; args: {args:?}"
        );
        // The credential store is a file: /dev/null in its place.
        assert!(
            binds_of(&args, "--ro-bind").contains(&("/dev/null", store.as_str())),
            "the credential store must be masked with /dev/null; args: {args:?}"
        );
    }

    #[test]
    fn the_agent_jail_keeps_the_network_and_clears_the_rest_of_the_environment() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let args = agent_args(&jail);

        assert!(
            args.iter().any(|a| a == "--share-net"),
            "auto installs dependencies, so the jail keeps the network; args: {args:?}"
        );
        assert!(!args.iter().any(|a| a == "--unshare-net"));
        let clear = args
            .iter()
            .position(|a| a == "--clearenv")
            .unwrap_or_else(|| panic!("the jail must clear the environment; args: {args:?}"));
        let first_setenv = args
            .iter()
            .position(|a| a == "--setenv")
            .expect("the jail sets its own variables");
        assert!(clear < first_setenv, "--clearenv must come first");

        let set: Vec<(&str, &str)> = args
            .windows(3)
            .filter(|w| w[0] == "--setenv")
            .map(|w| (w[1].as_str(), w[2].as_str()))
            .collect();
        let value_of = |name: &str| set.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
        assert_eq!(
            value_of("HOME"),
            Some(jail.home.to_string_lossy().as_ref()),
            "HOME is the person's home, not a scratch one: the toolchains live there"
        );
        assert_eq!(value_of("PATH"), Some(sanitized_path_value().as_str()));
        assert_eq!(value_of("TMPDIR"), Some("/tmp"));
        // The caller's own secrets are not handed to a command the model wrote.
        assert!(
            !set.iter().any(|(name, _)| name.starts_with("BLAZER_")
                || name.ends_with("_API_KEY")
                || *name == "SSH_AUTH_SOCK"
                || *name == "DISPLAY"),
            "no caller secret may reach the jail; set: {set:?}"
        );
    }

    /// Lote 105c (task `colgarse`): inside the jail there is no session bus to
    /// reach the keyring through and no terminal to type a password into. The
    /// credential helper that reads the keyring used to make `git push` and
    /// `gh` hang until the tool's budget ran out (§11 of the 105 report); with
    /// no bus to discover they fail at once with a sentence, and `git` is told
    /// not to prompt and not to open an askpass window.
    #[test]
    fn the_agent_jail_tells_git_there_is_no_keyring() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let args = agent_args(&jail);
        let set = pairs_of(&args, "--setenv");
        let value_of = |name: &str| set.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);

        assert_eq!(
            value_of("GIT_TERMINAL_PROMPT"),
            Some("0"),
            "git must never wait for a password on a terminal that is not there; set: {set:?}"
        );
        for name in ["GIT_ASKPASS", "SSH_ASKPASS"] {
            let value = value_of(name)
                .unwrap_or_else(|| panic!("{name} must be pointed at a program that fails; set: {set:?}"));
            assert!(
                value == "/bin/false" || value == "false",
                "{name} must not open a window: {value}"
            );
        }
        let bus = value_of("DBUS_SESSION_BUS_ADDRESS")
            .unwrap_or_else(|| panic!("the jail has no bus, and has to say so; set: {set:?}"));
        assert!(
            !Path::new(bus.trim_start_matches("unix:path=")).exists(),
            "the bus address has to point at nothing, not at the person's bus: {bus}"
        );
        assert_eq!(
            value_of("GH_PROMPT_DISABLED"),
            Some("1"),
            "gh must not ask either; set: {set:?}"
        );
    }

    #[test]
    fn the_agent_jail_runs_the_same_shell_as_outside() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let shell = vec!["-lc".to_string(), "cargo --version".to_string()];
        let invocation = build_agent_jail(&shell, &jail.workspace, &jail)
            .expect("the fixture jail starts in a folder that is there");
        assert_eq!(invocation.program, "bwrap");
        let expected = match ShellKind::detect() {
            ShellKind::Bash => "bash",
            ShellKind::Pwsh => "pwsh",
            ShellKind::PowerShell => "powershell",
            ShellKind::Cmd => "cmd",
        };
        let tail: Vec<&String> = invocation.args.iter().rev().take(3).collect();
        assert!(
            tail.iter().any(|arg| arg.as_str() == expected),
            "the jail must end in {expected} with its arguments; args: {:?}",
            invocation.args
        );
        assert_eq!(invocation.args.last().map(String::as_str), Some("cargo --version"));
    }

    /// Lote 105b: the ten toolchain caches of `AGENT_JAIL_CACHES`, made real in
    /// a fixture home — nine directories and cargo's `.package-cache`, which is
    /// a file.
    fn create_caches(home: &Path) {
        for rel in [
            ".cargo/registry",
            ".cargo/git",
            ".bun/install/cache",
            ".npm",
            ".cache/pip",
            ".cache/uv",
            "go/pkg/mod",
            ".rustup/downloads",
            ".rustup/tmp",
        ] {
            std::fs::create_dir_all(home.join(rel)).unwrap();
        }
        std::fs::write(home.join(".cargo/.package-cache"), b"").unwrap();
    }

    /// A command needs to fill the caches of `cargo`, `bun`, `npm`, `pip`, `go`
    /// and `uv` without being able to write the rest of the home: the caches are
    /// data a tool rebuilds, the home is the person's (lote 105b).
    #[test]
    fn the_caches_are_the_only_writable_thing_in_the_home() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        let args = agent_args(&jail);
        let caches = agent_jail_caches(&jail.home);

        assert_eq!(
            caches.len(),
            AGENT_JAIL_CACHES.len(),
            "this home has every cache on the list, so every row must be mounted: {caches:?}"
        );
        for cache in &caches {
            let path = cache.to_string_lossy().into_owned();
            assert!(
                binds_of(&args, "--bind").contains(&(path.as_str(), path.as_str())),
                "{path} is a cache and must be writable in the jail; args: {args:?}"
            );
        }
        // And nothing else is: every `--bind` that lands under the home is the
        // folder or one of those caches, never the home itself.
        for (source, dest) in binds_of(&args, "--bind") {
            let dest_path = Path::new(dest);
            assert!(
                dest_path == jail.workspace.as_path()
                    || !dest_path.starts_with(&jail.home)
                    || caches.iter().any(|cache| cache == dest_path),
                "{source} must not be writable in the jail: only the folder and the caches are; \
                 args: {args:?}"
            );
        }
    }

    /// A cache that is not there is not mounted, and the jail does not create it:
    /// a folder that only a tool would make is the tool's business.
    #[test]
    fn a_cache_that_is_not_there_is_neither_mounted_nor_created() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        std::fs::remove_dir_all(jail.home.join(".cache/uv")).unwrap();
        let args = agent_args(&jail);
        let missing = jail.home.join(".cache/uv");
        assert!(
            !agent_jail_caches(&jail.home).contains(&missing),
            "a cache that does not exist is not on the list"
        );
        assert!(
            !binds_of(&args, "--bind")
                .iter()
                .any(|(_, dest)| Path::new(dest) == missing),
            "a cache that does not exist is not mounted; args: {args:?}"
        );
        assert!(
            !missing.exists(),
            "the jail must not create the caches it mounts"
        );
    }

    /// One list, in one place, and the shape of it: the ten caches of lote
    /// 105b, a missing one dropped (and not created), the two stores a person
    /// can move followed inside the home, and a symlinked cache mounted where
    /// it really is.
    #[test]
    fn the_cache_list_is_one_list() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        assert!(
            agent_jail_caches(&home).is_empty(),
            "a home with none of the caches mounts nothing"
        );
        create_caches(&home);
        let resolved = |rel: &str| std::fs::canonicalize(home.join(rel)).unwrap();
        let expected: Vec<PathBuf> = [
            ".cargo/registry",
            ".cargo/git",
            ".cargo/.package-cache",
            ".bun/install/cache",
            ".npm",
            ".cache/pip",
            ".cache/uv",
            "go/pkg/mod",
            ".rustup/downloads",
            ".rustup/tmp",
        ]
        .iter()
        .map(|rel| resolved(rel))
        .collect();
        assert_eq!(
            agent_jail_caches(&home),
            expected,
            "the list is these ten, in this order"
        );

        // A cache that is not there drops out of the list, and is not created.
        std::fs::remove_dir_all(home.join(".cache/uv")).unwrap();
        let without_uv = agent_jail_caches(&home);
        assert!(
            !without_uv.contains(&resolved(".cache/pip").parent().unwrap().join("uv"))
                && without_uv.len() == expected.len() - 1,
            "a missing cache drops out of the list: {without_uv:?}"
        );
        assert!(!home.join(".cache/uv").exists(), "and is not created");

        // `CARGO_HOME` inside the home is the folder cargo will write, so it is
        // the one mounted; the default registry is not, because cargo would
        // never touch it.
        let moved = home.join("discos/cargo");
        std::fs::create_dir_all(moved.join("registry")).unwrap();
        let with_moved = agent_jail_caches_with(
            &home,
            &moved,
            &home.join(".rustup"),
            &home.join("go/pkg/mod"),
        );
        assert!(
            with_moved.contains(&std::fs::canonicalize(moved.join("registry")).unwrap()),
            "cargo's registry follows CARGO_HOME when it stays in the home: {with_moved:?}"
        );
        assert!(
            !with_moved.contains(&expected[0]),
            "and not the default one, which cargo would not use: {with_moved:?}"
        );

        // A symlinked cache is mounted at its target: bwrap refuses a symlink
        // destination, and one such cache would take the whole jail down.
        #[cfg(unix)]
        {
            let elsewhere = home.join("discos/npm-cache");
            std::fs::create_dir_all(&elsewhere).unwrap();
            std::fs::remove_dir_all(home.join(".npm")).unwrap();
            std::os::unix::fs::symlink(&elsewhere, home.join(".npm")).unwrap();
            let linked = agent_jail_caches(&home);
            assert!(
                linked.contains(&std::fs::canonicalize(&elsewhere).unwrap()),
                "a symlinked cache is mounted at its target: {linked:?}"
            );
            assert!(
                !linked
                    .iter()
                    .any(|path| path.file_name() == Some(std::ffi::OsStr::new(".npm"))),
                "and never at the symlink itself: {linked:?}"
            );
        }
    }

    /// A store variable that points outside the home is not the folder the jail
    /// mounts: the command would not see it, and the variable is not passed
    /// either, so the two agree on the default.
    #[test]
    fn a_store_outside_the_home_falls_back_to_the_default() {
        let home = Path::new("/home/someone");
        assert_eq!(store_in_home(home, None, ".cargo"), home.join(".cargo"));
        assert_eq!(
            store_in_home(home, Some("   "), ".cargo"),
            home.join(".cargo")
        );
        assert_eq!(
            store_in_home(home, Some("/home/someone/otro-cargo"), ".cargo"),
            home.join("otro-cargo")
        );
        assert_eq!(
            store_in_home(home, Some("/opt/cargo"), ".cargo"),
            home.join(".cargo"),
            "a store outside the home is one the jail cannot mount"
        );
    }

    /// The one test that asks the kernel instead of the argv: a real jail, a
    /// real command, and the four things the person asked to be true.
    #[test]
    fn a_real_jail_refuses_a_write_outside_the_folder() {
        if !bubblewrap_supported() {
            eprintln!(
                "skipped: no bwrap on this machine, so there is no jail to test. \
                 Install bubblewrap to run this one."
            );
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let script = [
            // Outside the folder: refused by the kernel, and nothing appears.
            "echo x > \"$HOME/fuera.txt\" 2>&1 || echo NOFUERA",
            // Inside the folder: fine.
            "touch dentro.txt && echo DENTRO",
            // Readable: the toolchain the agent has to be able to use.
            "cat \"$HOME/.cargo/env\" >/dev/null && echo CARGO",
            // Not there: the keys.
            "cat \"$HOME/.ssh/id_rsa\" 2>/dev/null || echo SINSSH",
            // Not there either: the credential store.
            "cat \"$HOME/.blazer/auth.json\" 2>/dev/null | wc -c",
            // Its own /tmp.
            "touch /tmp/scratch.jail && echo TMP",
        ]
        .join("\n");
        let shell = vec!["-lc".to_string(), script];
        let invocation = build_agent_jail(&shell, &jail.workspace, &jail)
            .expect("the fixture jail starts in a folder that is there");
        let output = invocation
            .into_std_command()
            .output()
            .expect("bwrap runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(stdout.contains("NOFUERA"), "writing the home must fail: {stdout}{stderr}");
        assert!(
            !jail.home.join("fuera.txt").exists(),
            "no file may appear in the home"
        );
        assert!(stdout.contains("DENTRO"), "writing the folder must work: {stdout}{stderr}");
        assert!(jail.workspace.join("dentro.txt").exists());
        assert!(stdout.contains("CARGO"), "~/.cargo must be readable: {stdout}{stderr}");
        assert!(stdout.contains("SINSSH"), "~/.ssh must not be there: {stdout}{stderr}");
        assert!(
            stdout.contains("\n0") || stdout.trim_end().ends_with("\n0"),
            "the credential store must read as empty: {stdout}{stderr}"
        );
        assert!(stdout.contains("TMP"), "the jail has a /tmp: {stdout}{stderr}");
    }

    /// The same through the kernel, for the caches (lote 105b): a command can
    /// write every cache on the list, including the one that is a file, and
    /// still cannot write the rest of the home.
    ///
    /// A fake home on purpose: what it writes must never reach the real caches
    /// of the person, and a fake one proves the mount is real write-back (the
    /// file has to appear on disk, not in a private layer).
    #[test]
    fn a_real_jail_writes_the_caches_and_not_the_rest_of_the_home() {
        if !bubblewrap_supported() {
            eprintln!(
                "skipped: no bwrap on this machine, so there is no jail to test. \
                 Install bubblewrap to run this one."
            );
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        let script = [
            "touch \"$HOME/.cargo/registry/probe\" && echo CARGO_CACHE",
            "touch \"$HOME/.npm/probe\" && echo NPM_CACHE",
            "touch \"$HOME/.cache/uv/probe\" && echo UV_CACHE",
            "printf x >> \"$HOME/.cargo/.package-cache\" && echo PACKAGE_CACHE",
            "touch \"$HOME/fuera.txt\" 2>/dev/null || echo FUERA_RO",
        ]
        .join("\n");
        let shell = vec!["-lc".to_string(), script];
        let invocation = build_agent_jail(&shell, &jail.workspace, &jail)
            .expect("the fixture jail starts in a folder that is there");
        let output = invocation.into_std_command().output().expect("bwrap runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        for marker in ["CARGO_CACHE", "NPM_CACHE", "UV_CACHE", "PACKAGE_CACHE"] {
            assert!(
                stdout.contains(marker),
                "the caches must be writable in the jail ({marker}): {stdout}{stderr}"
            );
        }
        for probe in [".cargo/registry/probe", ".npm/probe", ".cache/uv/probe"] {
            assert!(
                jail.home.join(probe).exists(),
                "{probe} must have been written in the real cache, not in a layer"
            );
        }
        assert!(
            stdout.contains("FUERA_RO"),
            "the rest of the home is still read-only: {stdout}{stderr}"
        );
        assert!(
            !jail.home.join("fuera.txt").exists(),
            "no file may appear outside the caches"
        );
    }

    /// Lote 132: a folder that is there when the argv is built can be gone when
    /// bwrap looks at the filesystem, and one such mount used to take the whole
    /// jail down — `bwrap: Can't find source path /tmp/.tmp…` and the command
    /// never ran. The whole suite did exactly this to a temporary home: another
    /// test restored `HOME` and deleted its folder while a jailed `bash` was on
    /// its way, and `host::tests::stop_kills_the_command_that_is_still_running`
    /// failed with bwrap's sentence instead of a pid.
    ///
    /// The kernel is the only witness that matters here: the mount is optional,
    /// so what is gone is skipped and the command runs.
    #[test]
    fn a_mount_that_is_gone_by_the_time_bwrap_looks_does_not_take_the_jail_down() {
        if !bubblewrap_supported() {
            eprintln!(
                "skipped: no bwrap on this machine, so there is no jail to test. \
                 Install bubblewrap to run this one."
            );
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let mut jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        // A folder the call asked to start in, outside the agent's folder: an
        // optional mount, like the caches.
        let elsewhere = tmp.path().join("otro-sitio");
        std::fs::create_dir_all(&elsewhere).unwrap();
        jail.extra_rw.push(elsewhere.clone());
        let cache = std::fs::canonicalize(jail.home.join(".cache/uv")).unwrap();

        let shell = vec!["-lc".to_string(), "echo DENTRO_DE_LA_JAULA".to_string()];
        let invocation = build_agent_jail(&shell, &jail.workspace, &jail)
            .expect("the fixture jail starts in a folder that is there");

        // Both go away between the argv and bwrap's own look.
        std::fs::remove_dir_all(&elsewhere).unwrap();
        std::fs::remove_dir_all(&cache).unwrap();

        let output = invocation.into_std_command().output().expect("bwrap runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stdout.contains("DENTRO_DE_LA_JAULA"),
            "the command must run anyway: {stdout}{stderr}"
        );
        assert!(
            !stderr.contains("Can't find source path"),
            "a mount that is gone has to be skipped, not fatal: {stderr}"
        );
    }

    /// The rule behind the test above, read off the argv: what a command cannot
    /// do without is a plain bind; everything else is asked for with `-try`, so
    /// bwrap skips it when the folder is gone. If a new optional mount is added
    /// without the twin, this test is where it shows.
    #[test]
    fn only_the_folder_and_the_start_are_plain_binds() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        let args = agent_args(&jail);
        let workspace = jail.workspace.to_string_lossy().into_owned();

        assert_eq!(
            pairs_of(&args, "--bind"),
            vec![(workspace.as_str(), workspace.as_str())],
            "the agent's folder is the only plain writable bind; args: {args:?}"
        );
        for (source, _) in pairs_of(&args, "--ro-bind") {
            assert!(
                source == "/dev/null",
                "{source} is a read-only mount that is not the credential mask, so it has to be \
                 optional and asked for with `-try`; args: {args:?}"
            );
        }
        // The home, and the caches on top of it, are all `-try`.
        let home = jail.home.to_string_lossy().into_owned();
        assert!(
            pairs_of(&args, "--ro-bind-try").contains(&(home.as_str(), home.as_str())),
            "the home goes away with a temporary one, so it is optional; args: {args:?}"
        );
        assert!(
            !pairs_of(&args, "--bind-try").is_empty(),
            "the caches are optional too; args: {args:?}"
        );
    }

    /// A home that is gone is dropped and the jail still comes up: the same
    /// rule as a cache. What a command then loses is a home it could not have
    /// read anyway, and what it keeps is the cage.
    #[test]
    fn a_home_that_is_gone_is_dropped_and_not_mounted() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        create_caches(&jail.home);
        // The home goes away after the call asked for a jail: the argv must not
        // carry it, and the folder the command works in is enough to run.
        std::fs::remove_dir_all(&jail.home).unwrap();
        let args = agent_args(&jail);

        assert!(
            !mounts_path(&args, &jail.home),
            "a home that is gone is not mounted; args: {args:?}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--chdir" && w[1] == jail.workspace.to_string_lossy()),
            "and the command still starts in its folder; args: {args:?}"
        );
    }

    /// Whether the argv mounts `path` at all, in either spelling.
    fn mounts_path(args: &[String], path: &Path) -> bool {
        let path = path.to_string_lossy().into_owned();
        binds_of(args, "--bind")
            .iter()
            .chain(binds_of(args, "--ro-bind").iter())
            .any(|(source, dest)| *source == path || *dest == path)
    }

    /// Lote 132: the two folders a jail cannot do without get a sentence that
    /// names them, and never bwrap's own text. `bash` then looks like a command
    /// that did not start; a person cannot tell that from "the command failed".
    #[test]
    fn the_jail_says_which_folder_is_gone_instead_of_bwrap_saying_it() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let shell = vec!["-lc".to_string(), "echo hi".to_string()];

        // The folder the call asked to start in.
        let gone = tmp.path().join("desaparecida");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        let error = build_agent_jail(&shell, &gone, &jail)
            .expect_err("a folder that is gone is not a place to start");
        let text = format!("{error:#}");
        assert!(
            text.contains(&gone.to_string_lossy().to_string()),
            "the sentence names the folder: {text}"
        );
        assert!(
            !text.contains("bwrap:"),
            "and is never bwrap's own text: {text}"
        );

        // And the agent's own folder, which is the other one it needs.
        let mut jail = agent_fixture(&tmp.path().join("otro"));
        let gone_workspace = jail.workspace.clone();
        std::fs::remove_dir_all(&gone_workspace).unwrap();
        jail.workspace = gone_workspace.clone();
        let error = build_agent_jail(&shell, &jail.home, &jail)
            .expect_err("the agent's folder is not there either");
        let text = format!("{error:#}");
        assert!(
            text.contains(&gone_workspace.to_string_lossy().to_string()),
            "the sentence names the agent's folder: {text}"
        );
        assert!(
            !text.contains("bwrap:"),
            "and is never bwrap's own text: {text}"
        );
    }

    // --- Lote 264: the jail does not share the machine's PID namespace --- //

    /// The PID namespace is asked for in the preamble of EVERY jail that
    /// passes through it — the agent's `auto` jail and the workspace one —
    /// exactly when the machine's probe allows it, and always before
    /// `--proc /proc`, the mount that fails where the namespace is refused.
    #[test]
    fn the_preamble_unshares_pids_exactly_when_the_machine_allows_it() {
        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let agent = agent_args(&jail);
        let root = PathBuf::from("/workspaces/abc");
        let m = manifest(&root);
        let workspace = args_of(&build_bwrap_command(
            "echo hi",
            &root,
            &m,
            &root.join("scratch"),
            &root.join("scratch/tmp"),
            "general",
        ));
        for (name, args) in [("agent", agent), ("workspace", workspace)] {
            assert_eq!(
                args.iter().any(|a| a == "--unshare-pid"),
                pid_namespace_supported(),
                "{name} jail: --unshare-pid must be there exactly when the probe allows it; \
                 args: {args:?}"
            );
            if let Some(at) = args.iter().position(|a| a == "--unshare-pid") {
                let proc_at = args
                    .iter()
                    .position(|a| a == "--proc")
                    .expect("the jail mounts its own /proc");
                assert!(
                    at < proc_at,
                    "{name} jail: --unshare-pid must precede --proc; args: {args:?}"
                );
            }
        }
    }

    /// Lote 264, the case that happened on 21-12: in `auto` a jailed agent
    /// killed the person's own `codex app-server` by PID, because the jail
    /// shared the machine's PID namespace and every process outside it was
    /// visible and signalable from inside. This is the kernel's answer: a
    /// `sleep` the test starts OUTSIDE the jail must survive a `kill` by its
    /// host PID attempted from inside, and a process the jail starts itself
    /// must still be killable from inside. Only processes this test created
    /// are ever signalled.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_real_jail_cannot_signal_a_process_outside_it() {
        if !bubblewrap_supported() {
            eprintln!(
                "skipped: no bwrap on this machine, so there is no jail to test. \
                 Install bubblewrap to run this one."
            );
            return;
        }
        if !pid_namespace_supported() {
            eprintln!(
                "skipped: this machine refuses a PID namespace inside the jail, so there is no \
                 process isolation to test; the jail runs as it did before, with a warning in \
                 the log."
            );
            return;
        }
        // A sleep of our own, outside the jail, killed whatever happens below.
        struct KillOnDrop(std::process::Child);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let outside = std::process::Command::new("sleep")
            .arg("300")
            .spawn()
            .expect("the outside sleep starts");
        let outside_pid = outside.id();
        let _guard = KillOnDrop(outside);

        let tmp = tempfile::tempdir().unwrap();
        let jail = agent_fixture(tmp.path());
        let script = format!(
            "kill {outside_pid} 2>/dev/null && echo MATO_FUERA || echo NO_PUDO_FUERA\n\
             sleep 30 & inner=$!\n\
             kill $inner 2>/dev/null && echo MATO_DENTRO || echo NO_PUDO_DENTRO\n\
             for i in $(seq 1 20); do kill -0 $inner 2>/dev/null || break; sleep 0.05; done\n\
             kill -0 $inner 2>/dev/null && echo INNER_SIGUE || echo INNER_MUERTO"
        );
        let shell = vec!["-lc".to_string(), script];
        let invocation = build_agent_jail(&shell, &jail.workspace, &jail)
            .expect("the fixture jail starts in a folder that is there");
        let output = invocation
            .into_std_command()
            .output()
            .expect("bwrap runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            stdout.contains("NO_PUDO_FUERA") && !stdout.contains("MATO_FUERA"),
            "a process outside the jail must not be signalable from inside: {stdout}{stderr}"
        );
        assert!(
            stdout.contains("MATO_DENTRO") && stdout.contains("INNER_MUERTO"),
            "a process inside the jail must still be killable from inside: {stdout}{stderr}"
        );
        // The host's own witness: the outside sleep is still alive.
        // SAFETY: `kill` takes no pointers; signal 0 only asks whether the
        // process exists, and the pid is this test's own child.
        assert!(
            unsafe { libc::kill(outside_pid as i32, 0) } == 0,
            "the sleep outside the jail must still be alive: {stdout}{stderr}"
        );
    }
}

#[cfg(test)]
mod proxy_env_tests {
    use super::proxy_env;

    #[test]
    fn a_command_hears_about_the_proxy_in_both_spellings() {
        let env = proxy_env(|name| match name {
            "HTTPS_PROXY" => Some("http://egress:3128".into()),
            "no_proxy" => Some("blazer".into()),
            "HTTP_PROXY" => Some("  ".into()),
            _ => None,
        });
        let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            ["HTTPS_PROXY", "https_proxy", "NO_PROXY", "no_proxy", "NODE_USE_ENV_PROXY"]
        );
        assert!(proxy_env(|_| None).is_empty(), "without a proxy nothing changes");
    }
}
