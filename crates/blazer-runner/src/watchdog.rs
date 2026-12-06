//! OOM watchdog: the runner's own valve before the kernel's OOM killer picks
//! a victim of its own.
//!
//! Each jail command already runs under a memory cap (`crate::cgroup`), but a
//! cap decides only who *may* ask for how much; it does not decide what
//! happens when several commands together, plus the runner itself, exhaust the
//! machine. At that point the kernel's OOM killer chooses by score and can pick
//! the runner — the one process whose death takes every workspace with it.
//!
//! This module watches the memory the machine really has left. When it falls
//! below a threshold, it kills **the biggest command in the jail** and says so:
//! the exec answer carries `killed_by_watchdog` and the model is told what
//! happened. It can only kill commands it registered itself
//! ([`register`]), so the runner, the agent, the server and anything else on
//! the machine are outside its reach by construction, not by care.
//!
//! One victim per tick, on purpose: after the kernel reclaims, the next tick
//! looks again, and a machine that recovers loses nothing more.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// The floor of the threshold: below half a gibibyte free, an allocation of a
/// few hundred MiB is enough for the kernel to start killing. The floor is what
/// binds in the runner container (2 GiB), where a sixteenth of the budget is
/// only 128 MiB.
pub const DEFAULT_FLOOR_BYTES: u64 = 512 * 1024 * 1024;

/// The proportional part of the threshold: a sixteenth of the memory budget.
/// On the 15 GiB laptop that is 960 MiB, on the 2 GiB container the floor wins.
pub const DEFAULT_SHARE: u64 = 16;

/// A command smaller than this is not worth killing: freeing 30 MiB when the
/// machine is short of a gigabyte buys nothing, and the command dies only to
/// make the watchdog feel useful.
pub const DEFAULT_MIN_VICTIM_BYTES: u64 = 64 * 1024 * 1024;

/// How often the free memory is looked at. Two seconds is short enough to act
/// before the kernel does, long enough to cost nothing.
pub const DEFAULT_POLL_SECS: u64 = 2;

/// One jail command as the watchdog sees it: who it is and how much memory it
/// holds. Kept free of paths and pids so the choice itself is a pure function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub run_id: String,
    pub bytes: u64,
}

/// What one tick does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Let the machine be: there is headroom, or nothing to free.
    Leave,
    /// Kill this run.
    Kill { run_id: String, bytes: u64 },
}

/// The biggest command, or nothing when every candidate measures zero.
///
/// Ties go to the one registered first: two identical hogs are both wrong, and
/// picking the same one every tick keeps the watchdog predictable.
pub fn pick_victim(candidates: &[Candidate]) -> Option<&Candidate> {
    let mut best: Option<&Candidate> = None;
    for candidate in candidates {
        if candidate.bytes == 0 {
            continue;
        }
        match best {
            Some(current) if current.bytes >= candidate.bytes => {}
            _ => best = Some(candidate),
        }
    }
    best
}

/// The threshold below which the machine counts as short on memory: a share of
/// the budget, never under the floor, and never more than half the budget (a
/// container smaller than twice the floor would otherwise be "short" always).
pub fn threshold_bytes(budget: u64, floor: u64, share: u64) -> u64 {
    let share = share.max(2);
    (budget / share).max(floor).min(budget / 2)
}

/// The free memory the watchdog trusts: the kernel's own `MemAvailable`, and
/// never more than what this container may still use before its own limit. In
/// the runner container the host's free memory can look plentiful while the
/// container itself is one allocation away from its `mem_limit`.
pub fn available_bytes(mem_available: u64, own_headroom: Option<u64>) -> u64 {
    match own_headroom {
        Some(headroom) => mem_available.min(headroom),
        None => mem_available,
    }
}

/// Decide one tick. `min_victim_bytes` keeps the watchdog from killing a
/// command that could not have caused the shortage.
pub fn decide(
    available: u64,
    threshold: u64,
    min_victim_bytes: u64,
    candidates: &[Candidate],
) -> Decision {
    if available >= threshold {
        return Decision::Leave;
    }
    match pick_victim(candidates) {
        Some(victim) if victim.bytes >= min_victim_bytes => Decision::Kill {
            run_id: victim.run_id.clone(),
            bytes: victim.bytes,
        },
        _ => Decision::Leave,
    }
}

/// What the machine has, right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vitals {
    /// Free memory as `available_bytes` decides it.
    pub available: u64,
    /// The memory this process may use: its container's limit when it has one,
    /// else the machine's total.
    pub budget: u64,
}

impl Vitals {
    /// Read `/proc/meminfo` and this process's own cgroup. A machine that
    /// answers neither falls to `(0, 0)`, and a zero budget makes the threshold
    /// zero, so `decide` leaves it alone instead of killing on a made-up number.
    pub fn read() -> Self {
        let (available, total) = meminfo();
        let own = own_cgroup_memory();
        Self {
            available: available_bytes(
                available,
                own.and_then(|(max, current)| max.map(|limit| limit.saturating_sub(current))),
            ),
            budget: own.and_then(|(max, _)| max).unwrap_or(total),
        }
    }
}

/// `(MemAvailable, MemTotal)` in bytes, from `/proc/meminfo`.
fn meminfo() -> (u64, u64) {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let field = |name: &str| -> u64 {
        text.lines()
            .find_map(|line| {
                let (key, rest) = line.split_once(':')?;
                (key.trim() == name).then(|| {
                    rest.split_whitespace()
                        .next()
                        .and_then(|kb| kb.parse::<u64>().ok())
                        .map(|kb| kb * 1024)
                        .unwrap_or(0)
                })
            })
            .unwrap_or(0)
    };
    (field("MemAvailable"), field("MemTotal"))
}

/// This process's own cgroup's `(memory.max, memory.current)`. `memory.max` is
/// `None` when the limit is `max` (no limit), so a machine without a container
/// does not pretend to have one.
fn own_cgroup_memory() -> Option<(Option<u64>, u64)> {
    let dir = own_cgroup_root()?;
    let max = std::fs::read_to_string(dir.join("memory.max"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok());
    let current = std::fs::read_to_string(dir.join("memory.current"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(0);
    Some((max, current))
}

/// Where this process's own cgroup lives in cgroupfs.
///
/// Inside a container with a private cgroup namespace `/proc/self/cgroup` says
/// `0::/`, and then `/sys/fs/cgroup` *is* the container's cgroup — that root is
/// the one holding `memory.max` (`mem_limit`), so it is the one to read.
fn own_cgroup_root() -> Option<PathBuf> {
    const ROOT: &str = "/sys/fs/cgroup";
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    match cgroup_path_from(&text) {
        Some(path) => Some(Path::new(ROOT).join(path.trim_start_matches('/'))),
        None => Some(PathBuf::from(ROOT)),
    }
}

/// The unified hierarchy's path out of `/proc/self/cgroup` (`0::/some/path`).
/// `None` means "the root is me": `0::/`, an empty path, or no v2 line at all.
fn cgroup_path_from(text: &str) -> Option<String> {
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .trim();
    if path.is_empty() || path == "/" {
        return None;
    }
    Some(path.to_string())
}

/// The caps one command runs under, as the watchdog needs them.
struct Slot {
    run_id: String,
    /// The `timeout`/bwrap leader, and the root of the tree to kill when the
    /// cgroup cannot be used.
    pid: u32,
    /// The run's own cgroup, when this machine let the runner create one.
    cgroup: Option<PathBuf>,
    killed: AtomicBool,
}

/// A registered command. Dropping it removes the run from the watchdog, so the
/// registry only ever holds commands that are still running.
pub struct RunSlot {
    slot: Arc<Slot>,
    token: u64,
}

impl RunSlot {
    /// Whether the watchdog killed this run (read after `wait`).
    pub fn was_killed(&self) -> bool {
        self.slot.killed.load(Ordering::SeqCst)
    }
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let runs = registry();
        let mut runs = runs.lock().unwrap_or_else(|e| e.into_inner());
        runs.retain(|(token, _)| *token != self.token);
    }
}

type Registry = Mutex<Vec<(u64, Arc<Slot>)>>;

fn registry() -> &'static Registry {
    static RUNS: OnceLock<Registry> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(Vec::new()))
}

/// The runs the watchdog may kill. Tests read it to prove a run leaves the
/// registry when it ends.
#[cfg(test)]
pub fn registered_ids() -> Vec<String> {
    let runs = registry();
    let runs = runs.lock().unwrap_or_else(|e| e.into_inner());
    runs.iter().map(|(_, slot)| slot.run_id.clone()).collect()
}

/// Register a running command so the watchdog can see it and, if it must, kill
/// it. The returned slot must live as long as the command.
pub fn register(run_id: String, pid: u32, cgroup: Option<PathBuf>) -> RunSlot {
    static TOKENS: AtomicU64 = AtomicU64::new(1);
    let slot = Arc::new(Slot {
        run_id,
        pid,
        cgroup,
        killed: AtomicBool::new(false),
    });
    let token = TOKENS.fetch_add(1, Ordering::Relaxed);
    let runs = registry();
    runs.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((token, Arc::clone(&slot)));
    RunSlot { slot, token }
}

/// What a kill did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Killed {
    pub run_id: String,
    pub bytes: u64,
    pub available: u64,
    pub threshold: u64,
}

/// The operator's knobs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// `false` turns the watchdog off (`BLAZER_RUNNER_OOM_WATCHDOG=0`).
    pub enabled: bool,
    pub floor_bytes: u64,
    pub share: u64,
    pub min_victim_bytes: u64,
    pub poll: Duration,
}

impl Config {
    pub fn from_env() -> Self {
        let read = |name: &str| std::env::var(name).ok();
        Self::from_raw(
            read("BLAZER_RUNNER_OOM_WATCHDOG").as_deref(),
            read("BLAZER_RUNNER_OOM_FLOOR_MB").as_deref(),
            read("BLAZER_RUNNER_OOM_SHARE").as_deref(),
            read("BLAZER_RUNNER_OOM_POLL_SECS").as_deref(),
        )
    }

    /// The same rules from raw strings, so they are testable without touching
    /// the process environment. Unset or unreadable keeps the default; `0`
    /// where a cap is measured in MiB lifts the floor (never the watchdog).
    pub fn from_raw(
        enabled: Option<&str>,
        floor_mb: Option<&str>,
        share: Option<&str>,
        poll_secs: Option<&str>,
    ) -> Self {
        let enabled = !matches!(
            enabled.map(str::trim),
            Some("0") | Some("false") | Some("off")
        );
        let floor_bytes = match floor_mb.map(str::trim) {
            None | Some("") => DEFAULT_FLOOR_BYTES,
            Some("0") => 0,
            Some(value) => value
                .parse::<u64>()
                .map(|mib| mib * 1024 * 1024)
                .unwrap_or(DEFAULT_FLOOR_BYTES),
        };
        let share = match share.map(str::trim) {
            None | Some("") => DEFAULT_SHARE,
            Some(value) => value
                .parse::<u64>()
                .ok()
                .filter(|n| *n >= 2)
                .unwrap_or(DEFAULT_SHARE),
        };
        let poll = Duration::from_secs(
            poll_secs
                .map(str::trim)
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_POLL_SECS),
        );
        Self {
            enabled,
            floor_bytes,
            share,
            min_victim_bytes: DEFAULT_MIN_VICTIM_BYTES,
            poll,
        }
    }
}

/// One tick: read nothing, decide from what the caller passes. Kept separate
/// from [`spawn`] so the choice and the kill are exercised without a full
/// machine.
pub fn run_once(vitals: &Vitals, config: &Config) -> Option<Killed> {
    let threshold = threshold_bytes(vitals.budget, config.floor_bytes, config.share);
    let candidates = live_candidates();
    match decide(
        vitals.available,
        threshold,
        config.min_victim_bytes,
        &candidates,
    ) {
        Decision::Leave => None,
        Decision::Kill { run_id, bytes } => {
            if !kill_registered(&run_id) {
                // The run ended between the measurement and the kill: nothing
                // to do, and nothing else may be touched.
                return None;
            }
            tracing::warn!(
                run = %run_id,
                bytes,
                available = vitals.available,
                threshold,
                "the OOM watchdog killed the biggest command in the jail: the machine \
                 was short of memory. The jail, the runner and every other process were \
                 left alone"
            );
            Some(Killed {
                run_id,
                bytes,
                available: vitals.available,
                threshold,
            })
        }
    }
}

/// What every registered run holds, measured.
fn live_candidates() -> Vec<Candidate> {
    let runs = registry();
    let runs = runs.lock().unwrap_or_else(|e| e.into_inner());
    runs.iter()
        .map(|(_, slot)| Candidate {
            run_id: slot.run_id.clone(),
            bytes: footprint(slot),
        })
        .collect()
}

/// The bytes a run holds: its cgroup's anonymous memory when it has a cgroup
/// (file cache there is reclaimable and is not what the kernel OOMs on), else
/// the resident set of its process tree.
fn footprint(slot: &Slot) -> u64 {
    slot.cgroup
        .as_deref()
        .and_then(cgroup_footprint)
        .or_else(|| tree_rss(slot.pid))
        .unwrap_or(0)
}

/// `anon` out of a cgroup's `memory.stat`, falling back to `memory.current`
/// when the field is missing.
fn cgroup_footprint(dir: &Path) -> Option<u64> {
    if let Ok(text) = std::fs::read_to_string(dir.join("memory.stat")) {
        if let Some(anon) = text.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let key = fields.next()?;
            // `anon` exactly: `anon_thp` is another line, not this one.
            (key == "anon")
                .then(|| fields.next().and_then(|value| value.parse::<u64>().ok()))
                .flatten()
        }) {
            return Some(anon);
        }
    }
    std::fs::read_to_string(dir.join("memory.current"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
}

/// The resident set of `root` and everything it forked.
#[cfg(unix)]
fn tree_rss(root: u32) -> Option<u64> {
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page = if page > 0 { page as u64 } else { 4096 };
    let mut table: Vec<(u32, u32, u64)> = Vec::new();
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        if let Some((_, ppid, rss_pages)) = process_stat(pid) {
            table.push((pid, ppid, rss_pages.saturating_mul(page)));
        }
    }
    let mut total = 0u64;
    let mut frontier = vec![root];
    while let Some(pid) = frontier.pop() {
        for (child, ppid, rss) in &table {
            if *ppid == pid {
                total = total.saturating_add(*rss);
                frontier.push(*child);
            }
        }
        if pid == root {
            if let Some((_, _, rss)) = table.iter().find(|(p, _, _)| *p == root) {
                total = total.saturating_add(*rss);
            }
        }
    }
    Some(total)
}

#[cfg(not(unix))]
fn tree_rss(_root: u32) -> Option<u64> {
    None
}

/// `(state, ppid, rss in pages)` out of `/proc/<pid>/stat`. The comm field can
/// hold spaces and parentheses, so the split starts after the last `)`.
#[cfg(unix)]
fn process_stat(pid: u32) -> Option<(char, u32, u64)> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = text.rsplit_once(')')?.1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    // After the last `)`: state (field 3), ppid (4), … rss (24).
    let state = fields.first()?.chars().next()?;
    let ppid = fields.get(1)?.parse().ok()?;
    let rss = fields.get(21)?.parse().ok()?;
    Some((state, ppid, rss))
}

/// Kill the run with this `run_id`, if it is still registered and still alive.
/// `false` means it was already gone — and then nothing is marked, because a
/// command that finished on its own must not be reported as a watchdog kill.
fn kill_registered(run_id: &str) -> bool {
    let runs = registry();
    let runs = runs.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, slot)) = runs.iter().find(|(_, slot)| slot.run_id == run_id) else {
        return false;
    };
    if !is_alive(slot) {
        return false;
    }
    // The flag goes up before the signal: the command can die and its `wait`
    // return while this thread is still in `kill`, and the answer it builds
    // must already carry the reason.
    slot.killed.store(true, Ordering::SeqCst);
    kill(slot);
    true
}

/// Whether the run still has something to kill: its cgroup is non-empty, or
/// its leader is a live process (a zombie is not, it already exited).
fn is_alive(slot: &Slot) -> bool {
    if let Some(dir) = slot.cgroup.as_deref() {
        let procs = std::fs::read_to_string(dir.join("cgroup.procs")).unwrap_or_default();
        if !procs.trim().is_empty() {
            return true;
        }
    }
    #[cfg(unix)]
    {
        return process_stat(slot.pid)
            .map(|(state, _, _)| state != 'Z' && state != 'X')
            .unwrap_or(false);
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Kill a run's whole tree: its cgroup when there is one (the kernel does the
/// walking, so a pid reused in between cannot be hit), else the tree the leader
/// forked.
fn kill(slot: &Slot) -> bool {
    let mut killed = false;
    if let Some(dir) = slot.cgroup.as_deref() {
        // cgroup v2's own kill switch: SIGKILLs every process in the subtree.
        if std::fs::write(dir.join("cgroup.kill"), "1").is_ok() {
            killed = true;
        } else if let Ok(procs) = std::fs::read_to_string(dir.join("cgroup.procs")) {
            for pid in procs.lines().filter_map(|p| p.trim().parse::<u32>().ok()) {
                killed |= kill_pid(pid);
            }
        }
    }
    killed | kill_tree(slot.pid)
}

#[cfg(unix)]
fn kill_tree(root: u32) -> bool {
    // One pass over /proc, then walk the parent links: asking the kernel for
    // the whole table again for every node turns a fork bomb into a long
    // directory scan at the worst possible moment.
    let mut children: Vec<(u32, u32)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if let Some((_, ppid, _)) = process_stat(pid) {
                children.push((pid, ppid));
            }
        }
    }
    let mut victims = vec![root];
    let mut index = 0;
    while index < victims.len() {
        let parent = victims[index];
        index += 1;
        for (pid, ppid) in &children {
            if *ppid == parent {
                victims.push(*pid);
            }
        }
    }
    // Deepest first: a parent that dies rehomes its children, and then nothing
    // is left to find them by.
    let mut killed = false;
    for pid in victims.into_iter().rev() {
        killed |= kill_pid(pid);
    }
    killed
}

#[cfg(not(unix))]
fn kill_tree(_root: u32) -> bool {
    false
}

#[cfg(unix)]
fn kill_pid(pid: u32) -> bool {
    // Pids 0 and 1 are "every process in my group" and init: never ours.
    if pid <= 1 {
        return false;
    }
    unsafe { libc::kill(pid as i32, libc::SIGKILL) == 0 }
}

#[cfg(not(unix))]
fn kill_pid(_pid: u32) -> bool {
    false
}

/// Start the watchdog. A no-op when the operator turned it off.
pub fn spawn() {
    let config = Config::from_env();
    if !config.enabled {
        tracing::info!("OOM watchdog off by operator request (BLAZER_RUNNER_OOM_WATCHDOG)");
        return;
    }
    tracing::info!(
        floor = config.floor_bytes,
        share = config.share,
        min_victim = config.min_victim_bytes,
        poll_secs = config.poll.as_secs(),
        "OOM watchdog watching the jail"
    );
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(config.poll).await;
            let vitals = Vitals::read();
            let _ = tokio::task::spawn_blocking(move || run_once(&vitals, &config)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates(runs: &[(&str, u64)]) -> Vec<Candidate> {
        runs.iter()
            .map(|(run_id, bytes)| Candidate {
                run_id: (*run_id).to_string(),
                bytes: *bytes,
            })
            .collect()
    }

    /// One registry for the whole test process, and a tick kills the biggest run
    /// in it. A test that registers a run takes this lock, so the registry holds
    /// only its own: without it, two tests that each register a fake run of the
    /// same size made the tick pick whichever came first — and when the loser was
    /// `run-safe`, a run whose pid is this very test binary, the tick SIGKILLed
    /// the suite (seen 06-12 while the lote ran, once in six).
    fn registry_turn() -> std::sync::MutexGuard<'static, ()> {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    const GIB: u64 = 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;

    #[test]
    fn the_biggest_command_in_the_jail_is_the_one_that_dies() {
        let runs = candidates(&[("cargo", 3 * GIB), ("node", 900 * MIB), ("bash", 40 * MIB)]);
        assert_eq!(
            decide(100 * MIB, 512 * MIB, 0, &runs),
            Decision::Kill {
                run_id: "cargo".into(),
                bytes: 3 * GIB,
            }
        );
    }

    #[test]
    fn one_tick_kills_one_command_and_the_biggest_wins() {
        let runs = candidates(&[("a", 600 * MIB), ("b", 900 * MIB)]);
        match decide(0, 512 * MIB, 0, &runs) {
            Decision::Kill { run_id, .. } => assert_eq!(run_id, "b"),
            other => panic!("expected one kill, got {other:?}"),
        }
    }

    #[test]
    fn a_machine_with_room_to_breathe_keeps_its_commands() {
        let runs = candidates(&[("cargo", 4 * GIB)]);
        assert_eq!(decide(2 * GIB, 512 * MIB, 0, &runs), Decision::Leave);
    }

    #[test]
    fn a_command_too_small_to_matter_is_not_a_victim() {
        // The machine is short, but the biggest command holds 40 MiB: killing
        // it frees nothing worth a dead command.
        let runs = candidates(&[("sleep", 40 * MIB)]);
        assert_eq!(decide(0, 512 * MIB, 64 * MIB, &runs), Decision::Leave);
    }

    #[test]
    fn a_run_without_a_measurement_is_not_a_victim() {
        // Every candidate measured zero (no cgroup, no /proc, a race): there is
        // no "biggest" to choose, and killing at random would break the promise.
        let runs = candidates(&[("a", 0), ("b", 0)]);
        assert_eq!(decide(0, 512 * MIB, 0, &runs), Decision::Leave);
    }

    #[test]
    fn ties_go_to_the_run_registered_first() {
        let runs = candidates(&[("first", 300 * MIB), ("second", 300 * MIB)]);
        assert_eq!(
            decide(0, 512 * MIB, 0, &runs),
            Decision::Kill {
                run_id: "first".into(),
                bytes: 300 * MIB,
            }
        );
    }

    #[test]
    fn the_threshold_is_a_share_with_a_floor() {
        // The 2 GiB runner container: a sixteenth is 128 MiB, the floor wins.
        assert_eq!(
            threshold_bytes(2 * GIB, DEFAULT_FLOOR_BYTES, DEFAULT_SHARE),
            512 * MIB
        );
        // A 15 GiB laptop: a sixteenth is 960 MiB and that is more than the floor.
        assert_eq!(
            threshold_bytes(15 * GIB, DEFAULT_FLOOR_BYTES, DEFAULT_SHARE),
            960 * MIB
        );
        // A big host: the share keeps the watchdog useful, not only the floor.
        assert_eq!(
            threshold_bytes(64 * GIB, DEFAULT_FLOOR_BYTES, DEFAULT_SHARE),
            4 * GIB
        );
    }

    #[test]
    fn the_threshold_never_takes_more_than_half_the_budget() {
        // A container smaller than twice the floor would otherwise be "short"
        // from the moment it starts, and the watchdog would kill on every tick.
        assert_eq!(
            threshold_bytes(256 * MIB, DEFAULT_FLOOR_BYTES, DEFAULT_SHARE),
            128 * MIB
        );
        assert_eq!(
            threshold_bytes(1 * GIB, DEFAULT_FLOOR_BYTES, DEFAULT_SHARE),
            512 * MIB
        );
    }

    #[test]
    fn the_containers_own_headroom_wins_over_the_hosts_free_memory() {
        // The host has 8 GiB free; this container may grow by 300 MiB.
        assert_eq!(available_bytes(8 * GIB, Some(300 * MIB)), 300 * MIB);
        // The other way round too: a nearly full host under a huge container.
        assert_eq!(available_bytes(200 * MIB, Some(4 * GIB)), 200 * MIB);
        // No limit of our own: the machine's number is the honest one.
        assert_eq!(available_bytes(8 * GIB, None), 8 * GIB);
    }

    #[test]
    fn the_operator_can_tune_or_turn_the_watchdog_off() {
        let defaults = Config::from_raw(None, None, None, None);
        assert!(defaults.enabled);
        assert_eq!(defaults.floor_bytes, DEFAULT_FLOOR_BYTES);
        assert_eq!(defaults.share, DEFAULT_SHARE);
        assert_eq!(defaults.min_victim_bytes, DEFAULT_MIN_VICTIM_BYTES);
        assert_eq!(defaults.poll, Duration::from_secs(DEFAULT_POLL_SECS));

        assert!(!Config::from_raw(Some("0"), None, None, None).enabled);
        assert!(!Config::from_raw(Some("false"), None, None, None).enabled);
        assert!(Config::from_raw(Some("1"), None, None, None).enabled);

        let tuned = Config::from_raw(None, Some("256"), Some("8"), Some("5"));
        assert_eq!(tuned.floor_bytes, 256 * MIB);
        assert_eq!(tuned.share, 8);
        assert_eq!(tuned.poll, Duration::from_secs(5));

        // Garbage is not a way to make the watchdog toothless.
        let garbage = Config::from_raw(None, Some("lots"), Some("1"), Some("soon"));
        assert_eq!(garbage.floor_bytes, DEFAULT_FLOOR_BYTES);
        assert_eq!(garbage.share, DEFAULT_SHARE);
        assert_eq!(garbage.poll, Duration::from_secs(DEFAULT_POLL_SECS));
    }

    #[test]
    fn the_cgroup_path_is_read_from_the_unified_hierarchy() {
        assert_eq!(
            cgroup_path_from("0::/user.slice/user-1000.slice/blazer-exec\n").as_deref(),
            Some("/user.slice/user-1000.slice/blazer-exec")
        );
        // A container with a private cgroup namespace: the root is us.
        assert_eq!(cgroup_path_from("0::/\n"), None);
        assert_eq!(cgroup_path_from(""), None);
        // A v1-only machine has no v2 line and nothing to read.
        assert_eq!(cgroup_path_from("2:cpu:/foo\n"), None);
    }

    #[test]
    fn the_footprint_of_a_cgroup_is_its_anonymous_memory() {
        // File cache is reclaimable and is not what the kernel OOMs on, so the
        // watchdog must not pick a command just because it wrote a big file.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("memory.stat"),
            "anon 734003200\nfile 5368709120\nkernel_stack 16384\n",
        )
        .unwrap();
        assert_eq!(cgroup_footprint(dir.path()), Some(700 * MIB));
    }

    #[test]
    fn the_footprint_falls_back_to_memory_current() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("memory.current"), "268435456\n").unwrap();
        assert_eq!(cgroup_footprint(dir.path()), Some(256 * MIB));
        assert_eq!(cgroup_footprint(dir.path().join("nope").as_path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_footprint_of_a_real_process_tree_is_not_zero() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        // Wait for the process to be resident before measuring it.
        let mut rss = 0;
        for _ in 0..50 {
            rss = tree_rss(child.id()).unwrap_or(0);
            if rss > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(rss > 0, "a live process must have a resident set");
    }

    #[test]
    fn a_run_leaves_the_registry_when_it_ends() {
        let _turn = registry_turn();
        let slot = register("run-that-ends".into(), std::process::id(), None);
        assert!(registered_ids().contains(&"run-that-ends".to_string()));
        drop(slot);
        // Only this id: other tests register their own runs in this registry.
        assert!(!registered_ids().contains(&"run-that-ends".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_already_finished_is_not_marked_killed() {
        let _turn = registry_turn();
        // The command exited between the measurement and the kill: nothing is
        // marked, because its answer must not blame a watchdog that never hit
        // it. A reaped pid (no /proc entry) and an unreaped zombie both count
        // as finished.
        let mut reaped = std::process::Command::new("true").spawn().unwrap();
        reaped.wait().unwrap();
        let gone = register("run-reaped".into(), reaped.id(), None);
        assert!(!kill_registered("run-reaped"));
        assert!(!gone.was_killed());

        let mut zombie = std::process::Command::new("true").spawn().unwrap();
        // Give it a moment to exit without reaping it: state `Z`.
        std::thread::sleep(Duration::from_millis(200));
        let still_there = register("run-zombie".into(), zombie.id(), None);
        assert!(!kill_registered("run-zombie"));
        assert!(!still_there.was_killed());
        let _ = zombie.wait();
        drop(gone);
        drop(still_there);
    }

    #[test]
    fn the_run_reports_its_own_kill() {
        let _turn = registry_turn();
        let slot = register("run-reported".into(), std::process::id(), None);
        assert!(!slot.was_killed());
        assert!(!kill_registered("run-reported-but-never-registered"));
        assert!(!kill_registered("run-unknown"));
        drop(slot);
    }

    #[cfg(unix)]
    #[test]
    fn the_watchdog_kills_the_biggest_run_and_leaves_everything_else_alone() {
        let _turn = registry_turn();
        // A fake run: a real process to kill, and a real cgroup folder whose
        // `memory.stat` claims 900 MiB. No memory is filled — the number is a
        // file — and it is the only run in the registry, because this test holds
        // `registry_turn`.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("memory.stat"), "anon 943718400\n").unwrap();
        let mut victim = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let mut bystander = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let slot = register(
            "run-victim".into(),
            victim.id(),
            Some(dir.path().to_path_buf()),
        );
        // Below the threshold, and the floor lifted out of the way: what is
        // being tested is the kill, not the numbers.
        let config = Config {
            min_victim_bytes: 0,
            ..Config::from_raw(None, Some("0"), None, None)
        };
        let killed = run_once(
            &Vitals {
                available: 0,
                budget: 2 * GIB,
            },
            &config,
        )
        .expect("a registered run over the cap must be killed");
        assert_eq!(killed.run_id, "run-victim");
        assert!(killed.bytes >= 900 * MIB);
        assert!(slot.was_killed());
        let status = victim.wait().unwrap();
        assert!(!status.success(), "the victim must be dead");
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "a process the watchdog does not know must not be touched"
        );
        let _ = bystander.kill();
        let _ = bystander.wait();
        // Nothing else was killed with it: this test process is alive.
        assert!(registered_ids().contains(&"run-victim".to_string()));
        drop(slot);
    }

    #[test]
    fn a_machine_with_room_to_breathe_does_not_touch_the_registry() {
        let _turn = registry_turn();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("memory.stat"), "anon 943718400\n").unwrap();
        let slot = register(
            "run-safe".into(),
            std::process::id(),
            Some(dir.path().to_path_buf()),
        );
        let config = Config::from_raw(None, None, None, None);
        assert_eq!(
            run_once(
                &Vitals {
                    available: 8 * GIB,
                    budget: 2 * GIB,
                },
                &config
            ),
            None
        );
        assert!(!slot.was_killed());
        drop(slot);
    }
}
