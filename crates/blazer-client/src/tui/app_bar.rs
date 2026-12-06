//! `[ui.bar]` — what the top bar paints, and the one figure on it that has to
//! be asked for (lote 135e).
//!
//! The bar already showed what a conversation has cost. This adds the branch of
//! the folder beside its path, and one switch per figure, so somebody who does
//! not want the money on screen can say so:
//!
//! ```toml
//! [ui.bar]
//! spend = false
//! branch = true
//! ```
//!
//! Two rules shape the module:
//!
//! - **The frame paints, it does not read.** `git` is a process, and a frame
//!   runs twenty-five times a second while anything animates. The branch is
//!   read in a task, on the blocking pool, at most once every [`BAR_READ_EVERY`],
//!   and the render only ever prints what that task left in [`Bar`]. With no
//!   runtime (a test, an embedder) nothing is read at all and the rest of the
//!   bar is unaffected.
//! - **Absent changes nothing.** A file that never mentions `[ui.bar]` gets the
//!   bar this TUI already had — the money in, the branch out — and a file that
//!   cannot be read or parsed keeps whatever the bar was showing, the way the
//!   server keeps the last `providers.json` instead of falling back to defaults.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{effective_workspace_dir, find_client_config_path, App, BlazerClientToml};

/// How often the bar is allowed to look at the world.
///
/// Both things it reads change rarely, and one of them costs a process. Two
/// seconds is nothing in CPU terms and one tick of delay between writing
/// `[ui.bar]` and seeing the bar move. The figure that can really go stale under
/// you is the branch — the agent moves it, `/review` moves it — which is why it
/// has a clock at all.
pub(crate) const BAR_READ_EVERY: Duration = Duration::from_secs(2);

/// Whether the next read is due. Never read is due at once. Pure, so the
/// cadence is tested without a clock or a file.
fn bar_read_due(next: Option<Instant>, now: Instant) -> bool {
    next.is_none_or(|at| now >= at)
}

/// `[ui.bar]`, resolved into the two answers the header needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BarPrefs {
    /// What this conversation has spent, in the header. On unless a file says
    /// otherwise: it is what the bar has always shown.
    pub spend: bool,
    /// The git branch of the folder, beside its path. Off unless asked: it costs
    /// a process and narrow terminals are narrow.
    pub branch: bool,
}

impl Default for BarPrefs {
    fn default() -> Self {
        Self {
            spend: true,
            branch: false,
        }
    }
}

impl BarPrefs {
    /// What a parsed `client.toml` says. Absent table, absent key, or a value
    /// this build does not understand: the bar of today, so installing this
    /// version does not rearrange anybody's header.
    pub(crate) fn of(config: &BlazerClientToml) -> Self {
        let Some(bar) = config.ui.as_ref().and_then(|ui| ui.bar.as_ref()) else {
            return Self::default();
        };
        Self {
            spend: bar.spend.unwrap_or(true),
            branch: bar.branch.unwrap_or(false),
        }
    }

    /// The same, as the file stands right now, or `None` when it cannot be read
    /// or parsed.
    ///
    /// `find_client_config_path` is the only resolver used here: the tests point
    /// it elsewhere (`config_paths::test_override`), and mounting `~` by hand
    /// would read the real `client.toml` of the person running the suite.
    pub(crate) fn on_disk() -> Option<Self> {
        let path = find_client_config_path()?;
        let content = std::fs::read_to_string(path).ok()?;
        let config: BlazerClientToml = toml::from_str(&content).ok()?;
        Some(Self::of(&config))
    }
}

/// What one background read found.
struct BarRead {
    /// `None` for no repository, a detached `HEAD`, or no git on this machine.
    /// All three are painted the same way: nothing.
    branch: Option<String>,
}

/// The live state of the bar: the settings as last read, and the branch the last
/// read found.
#[derive(Default)]
pub(crate) struct Bar {
    pub prefs: BarPrefs,
    /// Painted only when [`BarPrefs::branch`] says so — see
    /// [`Bar::shown_branch`].
    pub branch: Option<String>,
    next_read: Option<Instant>,
    read_in_flight: bool,
    inbox: Arc<Mutex<Option<BarRead>>>,
}

impl Bar {
    /// The branch the header may paint. One place, so "off in the file" cannot
    /// be remembered by the render and forgotten by the next reader.
    pub(crate) fn shown_branch(&self) -> Option<&str> {
        if !self.prefs.branch {
            return None;
        }
        self.branch.as_deref().filter(|name| !name.is_empty())
    }
}

/// The branch of `dir`: `None` for a detached `HEAD`, a folder that is not a
/// repository, or a machine without git. Blocking — it is one process — so it
/// runs on the blocking pool and never in a frame.
pub(crate) fn current_branch(dir: &std::path::Path) -> Option<String> {
    blazer_core::run_git(dir, &["branch", "--show-current"])
        .ok()
        .map(|branch| branch.trim().to_string())
        .filter(|branch| !branch.is_empty())
}

impl App {
    /// Read `[ui.bar]` at startup, so the first frame already paints the bar the
    /// file asks for instead of the default one for two seconds.
    pub(super) fn load_bar_prefs(&mut self) {
        if let Some(prefs) = BarPrefs::on_disk() {
            self.bar.prefs = prefs;
        }
    }

    /// The bar's clock, called once per loop pass. Re-reads `[ui.bar]` and, when
    /// it asks for it, sends one background read of the branch off the frame.
    /// Returns whether the bar has something new to paint.
    ///
    /// The settings are read here rather than in the task on purpose: they are a
    /// few hundred lines of TOML and this is the loop, not the frame — and a
    /// `branch = false` applies on this very tick instead of the next one.
    pub(super) fn tick_bar_task(&mut self) -> bool {
        let mut changed = self.poll_bar_inbox();
        let now = Instant::now();
        if !bar_read_due(self.bar.next_read, now) {
            return changed;
        }
        self.bar.next_read = Some(now + BAR_READ_EVERY);

        if let Some(prefs) = BarPrefs::on_disk() {
            if prefs != self.bar.prefs {
                self.bar.prefs = prefs;
                changed = true;
            }
        }
        if !self.bar.prefs.branch {
            // Off: a name the last read left is not painted anywhere any more.
            changed |= self.bar.branch.take().is_some();
            return changed;
        }
        if self.bar.read_in_flight {
            return changed;
        }
        // No runtime (a test, an embedder): nothing is read and nothing is
        // painted. The bar keeps working; the branch simply stays empty.
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return changed;
        };

        self.bar.read_in_flight = true;
        let dir = effective_workspace_dir();
        let inbox = self.bar.inbox.clone();
        handle.spawn(async move {
            let branch = tokio::task::spawn_blocking(move || current_branch(&dir))
                .await
                .ok()
                .flatten();
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(BarRead { branch });
            }
        });
        changed
    }

    /// What the last background read found, if it has arrived. Called every
    /// frame; it takes nothing until there is something to take.
    pub(super) fn poll_bar_inbox(&mut self) -> bool {
        let read = match self.bar.inbox.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(read) = read else {
            return false;
        };
        self.bar.read_in_flight = false;
        if self.bar.branch == read.branch {
            return false;
        }
        self.bar.branch = read.branch;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> BlazerClientToml {
        toml::from_str(text).expect("the fixture is TOML")
    }

    /// The bar somebody already has, and the two switches that change it. A
    /// file that says nothing must be the bar of today: this lot may not
    /// rearrange anybody's header by being installed.
    #[test]
    fn absent_means_the_bar_we_already_had() {
        let untouched = BarPrefs::of(&parsed("[connection]\nmode = \"direct\"\n"));
        assert!(untouched.spend, "the spend is on without a file saying so");
        assert!(!untouched.branch, "and no branch without `branch = true`");

        let asked = BarPrefs::of(&parsed("[ui.bar]\nspend = false\nbranch = true\n"));
        assert!(!asked.spend, "`spend = false` takes the money out");
        assert!(asked.branch, "`branch = true` asks for the branch");

        // One key alone leaves the other where it was: the table is not a pair
        // that has to be written whole.
        let half = BarPrefs::of(&parsed("[ui.bar]\nbranch = true\n"));
        assert!(half.spend, "no `spend`, so the money stays");
        assert!(half.branch);

        // A key this build does not know is kept: `save_client_toml`
        // re-serialises the whole file whenever any other setting is saved, so
        // dropping it would silently delete a setting a later version reads.
        let ahead = parsed("[ui.bar]\nbranch = true\ntokens = \"tokens\"\n");
        let written = toml::to_string_pretty(&ahead).expect("it writes back");
        assert!(
            written.contains("tokens = \"tokens\""),
            "a `[ui.bar]` key from a later build survives a save: {written}"
        );
    }

    /// The bar's one clock. Two seconds, and the decision of when belongs to the
    /// loop: a frame that owned it would run `git` at eight milliseconds.
    #[test]
    fn the_branch_is_read_every_two_seconds_and_never_in_the_frame() {
        assert_eq!(
            BAR_READ_EVERY,
            Duration::from_secs(2),
            "one `git branch` every two seconds is what this lot promised"
        );
        let start = Instant::now();
        assert!(bar_read_due(None, start), "never read: due at once");
        assert!(
            !bar_read_due(Some(start + Duration::from_millis(1_900)), start),
            "not again before the two seconds are up"
        );
        assert!(
            bar_read_due(
                Some(start + Duration::from_secs(2)),
                start + Duration::from_secs(2)
            ),
            "and due the moment they are"
        );
    }

    /// The worker: a real repository answers with its branch, and a folder that
    /// is not one answers with nothing — never with git's `fatal:` line, which
    /// would have to be painted somewhere.
    #[test]
    fn the_worker_reads_a_branch_and_says_nothing_outside_a_repository() {
        let Some(repo) = tiny_repo() else {
            return;
        };
        assert_eq!(current_branch(repo.path()).as_deref(), Some("main"));

        let plain = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            current_branch(plain.path()),
            None,
            "no repository, no branch, no noise"
        );
    }

    /// The switch applies with no runtime around (a test, an embedder): the
    /// settings are read, nothing is spawned and nothing panics. The file is the
    /// one `find_client_config_path` resolves — never `~` mounted by hand —
    /// which is what lets a suite point it at a temp file instead of reading the
    /// real `client.toml` of whoever runs the tests.
    #[test]
    fn the_tick_reads_the_resolved_file_and_spawns_nothing_without_a_runtime() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("blazer-client.toml");
        std::fs::write(&path, "[ui.bar]\nbranch = true\n").expect("the fixture");
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        let mut app = App::default();
        assert!(app.tick_bar_task(), "the switch is news: ask for a repaint");
        assert!(
            app.bar.prefs.branch,
            "read from the file the resolver named"
        );
        assert_eq!(
            app.bar.branch, None,
            "no runtime: nothing was read, so nothing is painted"
        );
    }

    /// `git` for the fixture, without the machine's own config (the same rule
    /// `app_review`'s fixture follows).
    fn git(dir: &std::path::Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// A repository on `main` with one commit. `None` when this machine has no
    /// git at all, which is not this test's business.
    fn tiny_repo() -> Option<tempfile::TempDir> {
        if !std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
        {
            return None;
        }
        let dir = tempfile::tempdir().expect("tempdir");
        if !git(dir.path(), &["init", "-q", "-b", "main"]) {
            return None;
        }
        std::fs::write(dir.path().join("a.txt"), "uno\n").unwrap();
        git(dir.path(), &["add", "a.txt"]);
        if !git(
            dir.path(),
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "-m",
                "uno",
            ],
        ) {
            return None;
        }
        Some(dir)
    }
}
