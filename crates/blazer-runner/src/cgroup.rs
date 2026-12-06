//! Per-run cgroup v2 caps: the one place that puts a command in a capped
//! cgroup and reads back what the kernel counted.
//!
//! Two callers, one mechanism: the snippet profile (`snippets.rs`) and every
//! command of the agent's jail (`exec.rs`). It used to live inside the snippet
//! runner, which is why the jail had a wall-clock budget and no memory ceiling.
//!
//! Why a cgroup and not `RLIMIT_NPROC`/`ulimit -v`: the jail deliberately
//! shares the container's PID namespace, so the rlimit counts the *outer*
//! user's processes (breaks the jail instantly on a dev box) and inside the
//! user namespace the check is bypassed entirely (proved empirically
//! 2026-08-03). A cgroup counts the run's own tree, wherever it runs.
//!
//! Where the cgroupfs is not writable (a dev box without a delegated cgroup)
//! the kernel has no per-run cap to offer: `exec.rs` sets the same ceilings as
//! rlimits instead (see `rlimits.rs`) and says so once in the log, and the
//! container's `--pids-limit`/`mem_limit` and the wall-clock `timeout` stay as
//! the backstops. The caps are verified after writing them, so "created the
//! folder but the controller is not there" never counts as capped.

use std::path::{Path, PathBuf};

/// The root of cgroupfs in the container. `BLAZER_RUNNER_CGROUP_ROOT` moves
/// it: a delegated user cgroup on a laptop, `/sys/fs/cgroup` in the image.
const DEFAULT_CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The caps one run gets. `None` in a field means "we do not cap that
/// controller"; the container's own limits are still there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub memory_bytes: Option<u64>,
    pub pids: Option<u64>,
    /// cgroup v2 `cpu.max` syntax, e.g. `"100000 100000"` for one core.
    pub cpu_max: Option<&'static str>,
}

/// What the run's cgroup counted by the time its process tree was gone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    /// `memory.events: oom_kill` — the kernel killed something in the tree.
    pub oom_kills: u64,
    /// `pids.events: max` — a fork was refused because of `pids.max`.
    pub pids_limit_hits: u64,
}

/// A per-run cgroup. Removed on drop.
pub struct RunCgroup {
    dir: PathBuf,
}

impl Drop for RunCgroup {
    fn drop(&mut self) {
        // A cgroup with live processes cannot be removed; the kernel refuses
        // and the folder is left for the next boot to clean. Best effort.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// The base cgroupfs root: the operator's, cgroupfs itself, or — on a machine
/// where `/sys/fs/cgroup` belongs to root but this session's own cgroup is
/// delegated (`systemd-run --user` territory) — that delegated folder.
///
/// The order matters: the image's root is the one the container limits live
/// under, and a laptop has none.
fn candidate_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(configured) = std::env::var("BLAZER_RUNNER_CGROUP_ROOT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        roots.push(PathBuf::from(configured));
    } else {
        roots.push(PathBuf::from(DEFAULT_CGROUP_ROOT));
    }
    // Our own cgroup, and its ancestors: on a systemd laptop the session's
    // folder is the first one this user can create children in.
    if let Some(own) = own_cgroup_dir() {
        let mut current = own.as_path();
        loop {
            if !roots.iter().any(|known| known == current) {
                roots.push(current.to_path_buf());
            }
            match current.parent() {
                Some(parent) if parent.starts_with(DEFAULT_CGROUP_ROOT) => current = parent,
                _ => break,
            }
        }
    }
    roots
}

/// This process's own cgroup directory, as `/proc/self/cgroup` names it
/// (`0::/some/path`).
fn own_cgroup_dir() -> Option<PathBuf> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    if path.is_empty() || path == "/" {
        return None;
    }
    Some(Path::new(DEFAULT_CGROUP_ROOT).join(path.trim_start_matches('/')))
}

/// Whether a cgroup can be created under `base` with the controllers the caps
/// need. Tries it for real: writing `cgroup.subtree_control` may fail quietly,
/// and a controller the parent does not delegate has no files to write in the
/// child at all.
///
/// The probe folder is unique per call: two jail commands run at once (the
/// runner serves several workspaces, and the tests run in parallel), and a
/// shared name made one of them see the other's folder and give up on the cap.
///
/// The folder it used comes back with the answer: that is the only folder a
/// caller may talk about. The rest of the machine's `blazer-probe-*` belongs to
/// other probes running at the same moment, and counting those as leftovers is
/// what made a test fail for a probe that had cleaned up perfectly (06-12).
fn probe_base(base: &Path) -> (bool, PathBuf) {
    static PROBES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let our_dir = base.join(format!(
        "blazer-probe-{}-{}",
        std::process::id(),
        PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    if std::fs::create_dir_all(&our_dir).is_err() {
        return (false, our_dir);
    }
    // Controllers must be enabled in OUR subtree_control before children can
    // use them; failures here just mean they were enabled already or are
    // unavailable — the per-cgroup writes below are what matter.
    let _ = std::fs::write(our_dir.join("cgroup.subtree_control"), "+pids +memory +cpu");
    let probe = our_dir.join("probe");
    let ok = std::fs::create_dir(&probe).is_ok() && probe.join("memory.max").exists();
    let _ = std::fs::remove_dir(&probe);
    let _ = std::fs::remove_dir(&our_dir);
    (ok, our_dir)
}

/// Whether a cgroup can be created under `base` with the controllers the caps
/// need.
fn prepare_base(base: &Path) -> bool {
    probe_base(base).0
}

/// A machine that does not delegate a cgroup fails on every run, so its warning
/// is said once: one line per command is one line too many to notice.
fn warn_once(reason: &str) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "the runner cannot put a run in its own cgroup ({reason}); per-run caps are not \
             available from the kernel here"
        );
    });
}

impl RunCgroup {
    /// Create `kind`'s (`"exec"`, `"snippets"`) run cgroup under the first
    /// base that can hold it, write the caps and check they stuck. `None`
    /// means the run goes ahead without a cgroup.
    pub fn create(kind: &str, run_id: &str, caps: Caps) -> Option<Self> {
        let base = candidate_roots()
            .into_iter()
            .find(|base| prepare_base(base));
        let Some(base) = base else {
            warn_once(&format!("cgroupfs is not writable for {kind}"));
            return None;
        };
        let our_dir = base.join(format!("blazer-{kind}"));
        if std::fs::create_dir_all(&our_dir).is_err() {
            warn_once(&format!("cannot create {}", our_dir.display()));
            return None;
        }
        // The controllers must be enabled in OUR subtree_control before a
        // child cgroup gets the files to cap it. Failures mean they were
        // already enabled; the read-back below is what decides.
        let _ = std::fs::write(our_dir.join("cgroup.subtree_control"), "+pids +memory +cpu");
        let dir = our_dir.join(run_id);
        if std::fs::create_dir(&dir).is_err() {
            warn_once("cannot create a per-run cgroup");
            return None;
        }
        let mut wrote = true;
        if let Some(bytes) = caps.memory_bytes {
            wrote &= std::fs::write(dir.join("memory.max"), bytes.to_string()).is_ok();
            // Without this the cap does not bind on a box with swap: the
            // kernel swaps the overrun out instead of killing it, and a
            // command that "cannot fit" finishes happily. Proved on the dev
            // laptop (24 GiB of swap): 256 MiB in a 64 MiB cgroup lived.
            let _ = std::fs::write(dir.join("memory.swap.max"), "0");
        }
        if let Some(pids) = caps.pids {
            wrote &= std::fs::write(dir.join("pids.max"), pids.to_string()).is_ok();
        }
        if let Some(cpu) = caps.cpu_max {
            wrote &= std::fs::write(dir.join("cpu.max"), cpu).is_ok();
        }
        let cgroup = RunCgroup { dir };
        // A controller the parent does not delegate leaves no file to write.
        // Without this check the run would look capped and would not be.
        if !wrote || !cgroup.holds_its_caps(caps) {
            warn_once(&format!(
                "the cgroup at {} could not take its caps",
                cgroup.dir().display()
            ));
            return None;
        }
        Some(cgroup)
    }

    /// The caps read back, so a silently ignored write is not mistaken for a
    /// cap that is in force.
    fn holds_its_caps(&self, caps: Caps) -> bool {
        let read = |name: &str| {
            std::fs::read_to_string(self.dir.join(name))
                .ok()
                .map(|text| text.trim().to_string())
        };
        match caps.memory_bytes {
            Some(bytes) if read("memory.max").as_deref() != Some(&*bytes.to_string()) => {
                return false
            }
            _ => {}
        }
        match caps.pids {
            Some(pids) if read("pids.max").as_deref() != Some(&*pids.to_string()) => return false,
            _ => {}
        }
        true
    }

    /// The file a child writes its own pid (`0` = "me") into before `exec`, so
    /// the command is inside the cap from its first instruction — moving the
    /// leader after `spawn()` leaves whatever it already forked outside.
    pub fn procs_file(&self) -> Option<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .open(self.dir.join("cgroup.procs"))
            .ok()
    }

    /// The run's own folder in cgroupfs: the watchdog kills through it, and
    /// tests read the caps back from it.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Move a process into the run's cgroup (best-effort, for callers that
    /// spawn first — e.g. a tokio child).
    pub fn apply(&self, pid: u32) {
        if let Err(e) = std::fs::write(self.dir.join("cgroup.procs"), pid.to_string()) {
            tracing::warn!("failed to move pid {pid} into its cgroup: {e}");
        }
    }

    /// What the kernel counted for this run so far.
    pub fn events(&self) -> Events {
        Events {
            oom_kills: counter(&self.dir.join("memory.events"), "oom_kill"),
            pids_limit_hits: counter(&self.dir.join("pids.events"), "max"),
        }
    }
}

/// One `name value` line out of a cgroup counter file (`memory.events`,
/// `pids.events`); 0 when the file or the line is missing.
fn counter(path: &Path, name: &str) -> u64 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| {
                    let mut parts = line.split_whitespace();
                    (parts.next() == Some(name))
                        .then(|| parts.next().and_then(|value| value.parse().ok()))
                        .flatten()
                })
        })
        .unwrap_or(0)
}

/// A probe of every candidate root, until one of them can hold a capped
/// cgroup: the answer, and the folders the probe used on the way (each is
/// removed before this returns). A test reads the folders so it can check the
/// probe cleaned up the folders it made — not that the machine has no
/// `blazer-probe-*`, which another probe at the same time still owns.
#[cfg(test)]
pub fn probe_availability() -> (bool, Vec<PathBuf>) {
    let mut used = Vec::new();
    for base in candidate_roots() {
        let (capped, dir) = probe_base(&base);
        used.push(dir);
        if capped {
            return (true, used);
        }
    }
    (false, used)
}

/// Whether this machine lets the runner create a capped cgroup at all.
///
/// Tests use it to skip with a loud line instead of asserting on a cap that
/// never existed. It creates and removes a real probe cgroup, because
/// "the folder exists" is not the same as "the controller is here".
#[cfg(test)]
pub fn available() -> bool {
    probe_availability().0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_counters_are_read_by_name_not_by_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.events");
        // The real order of cgroup v2's file, which is not alphabetical.
        std::fs::write(&path, "low 0\nhigh 0\nmax 0\noom 3\noom_kill 1\n").unwrap();
        assert_eq!(counter(&path, "oom_kill"), 1);
        assert_eq!(counter(&path, "max"), 0);
        assert_eq!(counter(&path, "missing"), 0);
        assert_eq!(counter(&dir.path().join("nope"), "oom_kill"), 0);
    }

    #[test]
    fn the_own_cgroup_is_read_from_the_unified_hierarchy() {
        // Whatever this machine answers, it must be a path under cgroupfs or
        // nothing — never a relative path that would land in the workspace.
        // A machine with no cgroupfs skips out loud: the old `if let` was green
        // without having checked anything at all (review lote 35, point 2.8).
        let Some(dir) = own_cgroup_dir() else {
            eprintln!(
                "skip: this machine has no cgroupfs under {}",
                DEFAULT_CGROUP_ROOT
            );
            return;
        };
        assert!(dir.starts_with(DEFAULT_CGROUP_ROOT), "{dir:?}");
    }

    /// The base a probe would use, found the way the probe finds it: a folder
    /// can be made here. `None` on a machine where cgroupfs takes none.
    fn a_writable_base() -> Option<PathBuf> {
        candidate_roots().into_iter().find(|base| {
            let canary = base.join(format!("blazer-probe-canary-{}", std::process::id()));
            match std::fs::create_dir(&canary) {
                Ok(()) => {
                    let _ = std::fs::remove_dir(&canary);
                    true
                }
                Err(_) => false,
            }
        })
    }

    /// The probe is the test's own skip condition, so it has to be honest: it
    /// must not leave the probe folders behind.
    ///
    /// Only the folders *this* call made are the test's business. A second probe
    /// can be running at the same time — another worktree, another Vibe, this
    /// suite with threads — and its folder is not a leftover of ours: counting
    /// every `blazer-probe-*` on the machine (what this test did until 06-12)
    /// failed for a probe that had cleaned up perfectly, once, while 114/116/117
    /// were merged.
    #[test]
    fn the_probe_cleans_up_after_itself() {
        let Some(base) = a_writable_base() else {
            eprintln!("skip: this machine lets no folder into cgroupfs");
            return;
        };
        // The other probe starts: its folder lives as long as it works.
        let someone_else = base.join(format!("blazer-probe-{}-someone-else", std::process::id()));
        std::fs::create_dir(&someone_else).unwrap();
        let (_, ours) = probe_availability();
        let kept: Vec<&PathBuf> = ours.iter().filter(|dir| dir.exists()).collect();
        let _ = std::fs::remove_dir(&someone_else);
        assert!(kept.is_empty(), "the probe left {kept:?} behind");
        assert!(
            !ours.is_empty(),
            "a probe always says which folder it used"
        );
    }
}
