//! The stand-in for a per-run cgroup on a machine that does not delegate one.
//!
//! The caps themselves are the same ones `cgroup.rs` writes — one memory ceiling
//! and one process ceiling per command of the agent's jail — but a cgroup counts
//! a tree and the kernel kills it. Here the kernel counts one process at a time
//! and an allocation simply fails. It is weaker on purpose, and it is the only
//! ceiling a laptop gets: cgroupfs under `/sys/fs/cgroup` belongs to root and
//! the session's own cgroup is not delegated, which is where the runner used to
//! carry on uncapped with a line in the log.
//!
//! Two facts decide the shape:
//!
//! - **`RLIMIT_AS` is per process.** A command with ten children gets ten
//!   ceilings, so this is a ceiling on one process, not on the jail's total. The
//!   container's `mem_limit` and the OOM watchdog are the backstops for the sum.
//! - **`RLIMIT_NPROC` counts every task of the real uid**, not the jail's. Set
//!   to the cap alone it breaks the jail on a desktop at once: `bwrap` fails in
//!   `clone` with EAGAIN while the session has hundreds of threads (measured
//!   05-12: 2 459 tasks for uid 1000, and a limit of 40 kills the jail before it
//!   starts). So the limit is the account's current task count plus the cap: the
//!   jail may add its own processes and nothing else moves.

use std::sync::Once;

/// What to set on the child, worked out in the parent (the process between fork
/// and exec may not allocate, and reading `/proc` does).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// `RLIMIT_AS`, in bytes.
    pub memory_bytes: Option<u64>,
    /// `RLIMIT_NPROC`, already carrying the headroom of the run's own account.
    pub tasks: Option<u64>,
    /// The process cap the caller asked for, or `None` when it could not be
    /// applied: the answer says what was in force, never what was wished for.
    pub pids_cap: Option<u64>,
}

/// Warn once that this machine caps by rlimit instead of by cgroup. Per run it
/// would be a line per command, which is how a real warning gets ignored.
pub fn warn_fallback_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            "this machine does not let the runner create a capped cgroup; each command of the \
             jail is capped with rlimits instead (memory per process, processes against what the \
             account already runs). The container limits and the wall clock are still the backstop."
        );
    });
}

/// Work out the rlimits for one run: the memory ceiling as asked, and a process
/// ceiling with headroom over what the account is already running.
pub fn plan(memory_bytes: Option<u64>, pids: Option<u64>) -> Plan {
    let tasks = match (pids, tasks_of_our_uid()) {
        (Some(cap), Some(running)) => Some(tasks_limit(running, cap)),
        // Without a count of our own account a bare `RLIMIT_NPROC` is a way to
        // break the jail, not to cap it: no process ceiling this run.
        (Some(_), None) => None,
        (None, _) => None,
    };
    Plan {
        memory_bytes,
        tasks,
        pids_cap: tasks.and(pids),
    }
}

/// The number the kernel gets: what the account already runs plus the cap the
/// operator asked for. Split out so the arithmetic is testable without reading
/// a `/proc` that moves under the test's feet.
pub fn tasks_limit(running: u64, cap: u64) -> u64 {
    running.saturating_add(cap)
}

/// Every thread this account is running, which is what `RLIMIT_NPROC` counts.
/// `None` when `/proc` cannot be read, so the caller can skip the cap rather
/// than guess.
#[cfg(unix)]
pub fn tasks_of_our_uid() -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let uid = unsafe { libc::getuid() };
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut total: u64 = 0;
    let mut counted_any = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        // The directory's owner is the process's real uid, which saves reading
        // and parsing a status file for every pid on the box.
        let Ok(meta) = entry.metadata() else { continue };
        if meta.uid() != uid {
            continue;
        }
        counted_any = true;
        let Ok(status) = std::fs::read_to_string(format!("/proc/{name}/status")) else {
            continue;
        };
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("Threads:") {
                if let Ok(threads) = value.trim().parse::<u64>() {
                    total = total.saturating_add(threads);
                }
                break;
            }
        }
    }
    counted_any.then_some(total)
}

#[cfg(not(unix))]
pub fn tasks_of_our_uid() -> Option<u64> {
    None
}

/// Put the plan on the calling process. Called between `fork` and `exec`, so:
/// no allocation, no logging, no `?` — a limit that cannot be set is left
/// alone and the caller's backstops stay.
#[cfg(unix)]
pub fn apply(plan: Plan) {
    if let Some(bytes) = plan.memory_bytes {
        set_limit(libc::RLIMIT_AS, bytes);
    }
    if let Some(tasks) = plan.tasks {
        set_limit(libc::RLIMIT_NPROC, tasks);
    }
}

#[cfg(not(unix))]
pub fn apply(_plan: Plan) {}

/// glibc spells the resource id as its own type; musl and the rest use `c_int`.
#[cfg(all(unix, target_env = "gnu"))]
type Resource = libc::__rlimit_resource_t;
#[cfg(all(unix, not(target_env = "gnu")))]
type Resource = libc::c_int;

/// Lower one limit, never raise it: an unprivileged process cannot move the
/// hard ceiling, and asking for more than it allows fails the whole call, which
/// would leave the run uncapped.
#[cfg(unix)]
fn set_limit(resource: Resource, value: u64) {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `getrlimit` writes into the struct we own.
    if unsafe { libc::getrlimit(resource, &mut current) } != 0 {
        return;
    }
    let mut wanted = value as libc::rlim_t;
    if current.rlim_max != libc::RLIM_INFINITY && wanted > current.rlim_max {
        wanted = current.rlim_max;
    }
    let limit = libc::rlimit {
        rlim_cur: wanted,
        rlim_max: if current.rlim_max == libc::RLIM_INFINITY {
            wanted
        } else {
            current.rlim_max.min(wanted.max(current.rlim_cur))
        },
    };
    // SAFETY: plain `setrlimit` on the calling process.
    unsafe {
        libc::setrlimit(resource, &limit);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The process ceiling we hand the kernel carries the account's own tasks:
    /// a bare cap breaks `bwrap` before the jail exists (measured 05-12). The
    /// count itself is read from `/proc` and moves while a test runs, so the
    /// arithmetic is pinned here and the read is checked separately.
    #[test]
    fn the_process_ceiling_leaves_room_for_what_the_account_already_runs() {
        assert_eq!(
            tasks_limit(2459, 24),
            2483,
            "the cap is 24 tasks ON TOP of what the account runs"
        );
        let running = tasks_of_our_uid().expect("/proc is readable in a test");
        assert!(running > 0, "a running account has at least one thread");
        let planned = plan(None, Some(24));
        let tasks = planned.tasks.expect("a cap with a count is a limit");
        assert!(
            tasks > 24,
            "a bare 24 would be the whole session's threads, not this run's: got {tasks}"
        );
        assert_eq!(planned.pids_cap, Some(24));
    }

    /// A plan with nothing asked for caps nothing: `0` on the knob means the
    /// operator lifted it, and a lifted cap must not become a hard zero.
    #[test]
    fn nothing_asked_for_caps_nothing() {
        assert_eq!(plan(None, None), Plan::default());
        assert_eq!(
            plan(Some(1024), None),
            Plan {
                memory_bytes: Some(1024),
                tasks: None,
                pids_cap: None,
            }
        );
    }

    /// What the answer reports is the cap the operator asked for, not the
    /// headroom the kernel needs to hear. Those are different numbers and the
    /// model reads the first one.
    #[test]
    fn the_answer_reports_the_cap_not_the_headroom() {
        let planned = plan(Some(64), Some(24));
        assert_eq!(planned.pids_cap, Some(24));
        assert!(planned.tasks.unwrap() > 24, "the kernel gets room to spare");
    }
}
