//! Bubblewrap jail builder shared by blazer-core's local workspace_exec and the
//! blazer-runner exec daemon. One source of truth for how a workspace command is
//! sandboxed: read-only system, read-write only the workspace dirs.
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

pub fn build_bwrap_command_with_options(
    command: &str,
    cwd: &Path,
    manifest: &WorkspaceManifest,
    scratch_home: &Path,
    scratch_tmp: &Path,
    profile: &str,
    options: SandboxOptions,
) -> std::process::Command {
    let shell = ShellKind::detect();
    let mut cmd = std::process::Command::new("bwrap");
    // Unshare selectively rather than `--unshare-all`. Inside a Docker container,
    // `--unshare-pid` makes mounting a fresh /proc fail ("Can't mount proc on
    // /newroot/proc: Operation not permitted") even with CAP_SYS_ADMIN, because a
    // new PID namespace can't get a usable procfs without more privilege than we
    // grant. We keep every other namespace (user/mount/ipc/uts/cgroup) for
    // isolation and skip only the PID namespace — the runner container runs nothing
    // but the daemon, so sharing its PID view is an acceptable trade.
    cmd.arg("--die-with-parent")
        .arg("--new-session")
        // Drop ALL capabilities unconditionally. `--unshare-user-try` only *tries*
        // the user namespace; if it fails (some Docker configs) caps would NOT be
        // dropped. `--cap-drop ALL` guarantees the jailed process has none.
        .arg("--cap-drop")
        .arg("ALL")
        .arg("--unshare-user-try")
        .arg("--unshare-ipc")
        .arg("--unshare-uts")
        .arg("--unshare-cgroup-try");
    if options.no_net {
        cmd.arg("--unshare-net");
    } else {
        cmd.arg("--share-net"); // allow npm/pip/cargo to fetch packages
    }
    cmd.arg("--proc").arg("/proc").arg("--dev").arg("/dev");
    // bwrap hands the jailed process a copy of ITS OWN environment unless it is
    // told to clear it, so without this line every secret the runner holds — its
    // own API token, any provider key in its environment — was readable by a
    // command the model wrote, and the runner's own API was one `curl` away from
    // the jail meant to contain it (lote 92). The variables the jail is supposed
    // to have are set explicitly below, so clearing takes nothing away.
    cmd.arg("--clearenv");
    if let Some(bytes) = options.tmpfs_bytes {
        // `--size` applies to the tmpfs mounted right after it.
        cmd.arg("--size").arg(bytes.to_string());
    }
    cmd.arg("--tmpfs").arg("/tmp").arg("--dir").arg("/run");

    for path in ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/opt"] {
        if Path::new(path).exists() {
            cmd.arg("--ro-bind").arg(path).arg(path);
        }
    }

    if let Ok(path_value) = std::env::var("PATH") {
        for entry in path_value
            .split(':')
            .filter(|value| !value.trim().is_empty())
        {
            let entry_path = Path::new(entry);
            if entry_path.exists() {
                cmd.arg("--ro-bind").arg(entry).arg(entry);
            }
        }
    }

    // repo/ holds git clones (rw). It is a first-class workspace dir per the
    // web-workspaces design, and the runner's clone target — without this bind
    // `git clone` into repo/ and `--chdir repo/<name>` both fail because the
    // directory simply does not exist inside the jail's mount namespace. Bind it
    // only when present (the runner always creates it; the local core path may
    // not), exactly like the optional system dirs above.
    if let Some(repo_dir) = &manifest.repo_dir {
        if repo_dir.exists() {
            cmd.arg("--bind").arg(repo_dir).arg(repo_dir);
        }
    }

    cmd.arg("--ro-bind")
        .arg(&manifest.attachments_dir)
        .arg(&manifest.attachments_dir)
        .arg("--bind")
        .arg(&manifest.artifacts_dir)
        .arg(&manifest.artifacts_dir)
        .arg("--bind")
        .arg(&manifest.scratch_dir)
        .arg(&manifest.scratch_dir)
        .arg("--bind")
        .arg(&manifest.logs_dir)
        .arg(&manifest.logs_dir)
        .arg("--chdir")
        .arg(cwd)
        .arg("--setenv")
        .arg("PATH")
        .arg(sanitized_path_value())
        .arg("--setenv")
        .arg("LANG")
        .arg(
            std::env::var("LANG")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".into()),
        )
        .arg("--setenv")
        .arg("HOME")
        .arg(scratch_home)
        .arg("--setenv")
        .arg("TMPDIR")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("TMP")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("TEMP")
        .arg(scratch_tmp)
        .arg("--setenv")
        .arg("BLAZER_WORKSPACE_ROOT")
        .arg(&manifest.workspace_root)
        .arg("--setenv")
        .arg("BLAZER_ATTACHMENTS_DIR")
        .arg(&manifest.attachments_dir)
        .arg("--setenv")
        .arg("BLAZER_ARTIFACTS_DIR")
        .arg(&manifest.artifacts_dir)
        .arg("--setenv")
        .arg("BLAZER_SCRATCH_DIR")
        .arg(&manifest.scratch_dir)
        .arg("--setenv")
        .arg("BLAZER_LOGS_DIR")
        .arg(&manifest.logs_dir)
        .arg("--setenv")
        .arg("BLAZER_WORKSPACE_EXEC_PROFILE")
        .arg(profile);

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
            cmd.arg("--seccomp").arg(fd.to_string());
        }
    }

    match shell {
        ShellKind::Pwsh => {
            cmd.arg("pwsh")
                .arg("-NoProfile")
                .arg("-NonInteractive")
                .arg("-Command")
                .arg(command);
        }
        ShellKind::PowerShell => {
            cmd.arg("powershell")
                .arg("-NoProfile")
                .arg("-NonInteractive")
                .arg("-Command")
                .arg(command);
        }
        ShellKind::Bash => {
            cmd.arg("bash").arg("-lc").arg(command);
        }
        ShellKind::Cmd => {
            cmd.arg("cmd").arg("/C").arg(command);
        }
    }

    cmd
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
}
