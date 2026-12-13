//! `[ui.bar]` — what the bar paints, and the two figures that have to be
//! asked for (lotes 135e and 135g; the branch moved under the composer and
//! turned on by default on 13-12). The top bar shows what a conversation has
//! cost; the line under the composer shows the branch of the folder, with how
//! far it is from the one it tracks (`⎇ main ↑2 ↓1`). One switch per figure, so
//! somebody who does not want either on screen can say so:
//!
//! ```toml
//! [ui.bar]
//! spend = false
//! branch = false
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
//! - **Absent changes nothing.** A file that never mentions `[ui.bar]` gets
//!   both figures — the money on the top bar, the branch under the composer —
//!   and a file that cannot be read or parsed keeps whatever the bar was
//!   showing, the way the server keeps the last `providers.json` instead of
//!   falling back to defaults.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{effective_workspace_dir, find_client_config_path, App, BlazerClientToml};
use crate::tui::messages::display_width;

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
    /// The git branch of the folder, under the composer. On unless a file says
    /// otherwise: «rama abajo, que hay hueco ahí» (13-12). The line under the
    /// box has the room, and the branch is where the person is typing.
    pub branch: bool,
}

impl Default for BarPrefs {
    fn default() -> Self {
        Self {
            spend: true,
            branch: true,
        }
    }
}

impl BarPrefs {
    /// What a parsed `client.toml` says. Absent table, absent key, or a value
    /// this build does not understand: the bar of the factory, so installing
    /// this version does not rearrange anybody's screen.
    pub(crate) fn of(config: &BlazerClientToml) -> Self {
        let Some(bar) = config.ui.as_ref().and_then(|ui| ui.bar.as_ref()) else {
            return Self::default();
        };
        Self {
            spend: bar.spend.unwrap_or(true),
            branch: bar.branch.unwrap_or(true),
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BarRead {
    /// `None` for no repository, a detached `HEAD`, or no git on this machine.
    /// All three are painted the same way: nothing.
    branch: Option<String>,
    /// How far this branch is from the one it tracks, when it tracks one.
    deltas: BranchDeltas,
}

/// How far the branch is from its upstream, in the order git prints it: the
/// commits to send, then the commits to bring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct BranchDeltas {
    /// Here but not there: what a `push` would send.
    pub ahead: usize,
    /// There but not here: what a `pull` would bring.
    pub behind: usize,
}

impl BranchDeltas {
    /// The figures as the bar paints them, or `None` when there is nothing to
    /// say: level with the upstream is a name and no figures, and a zero is not
    /// a figure — `main ↑0 ↓0` is noise beside a name that already says it.
    pub(crate) fn text(&self) -> Option<String> {
        match (self.ahead, self.behind) {
            (0, 0) => None,
            (ahead, 0) => Some(format!("↑{ahead}")),
            (0, behind) => Some(format!("↓{behind}")),
            (ahead, behind) => Some(format!("↑{ahead} ↓{behind}")),
        }
    }
}

/// Two figures, ahead first, as git prints them: `2\t1`. Anything else is no
/// answer at all, so the bar paints the name without a figure rather than with
/// a number nobody counted.
pub(crate) fn parse_deltas(text: &str) -> Option<BranchDeltas> {
    let mut figures = text.split_whitespace();
    let ahead = figures.next()?.parse().ok()?;
    let behind = figures.next()?.parse().ok()?;
    if figures.next().is_some() {
        return None;
    }
    Some(BranchDeltas { ahead, behind })
}

/// The label the mode line may paint in `room` columns: the branch with its
/// figures when the whole thing fits, the branch alone when only that does, and
/// nothing when not even that. A trimmed branch name reads as another branch,
/// which is worse than no branch at all.
fn fit_branch_label(name: &str, deltas: BranchDeltas, room: usize) -> Option<String> {
    let alone = format!("⎇ {name}");
    let whole = match deltas.text() {
        Some(figures) => format!("{alone} {figures}"),
        None => alone.clone(),
    };
    if display_width(&whole) <= room {
        return Some(whole);
    }
    (display_width(&alone) <= room).then_some(alone)
}

/// The live state of the bar: the settings as last read, and what the last read
/// found.
#[derive(Default)]
pub(crate) struct Bar {
    pub prefs: BarPrefs,
    /// Painted only when [`BarPrefs::branch`] says so — see
    /// [`Bar::branch_label`].
    pub branch: Option<String>,
    /// The figures that came with [`Bar::branch`], if it tracks anything.
    pub deltas: BranchDeltas,
    next_read: Option<Instant>,
    read_in_flight: bool,
    inbox: Arc<Mutex<Option<BarRead>>>,
}

impl Bar {
    /// The branch the mode line may paint, cut to `room` columns. One place, so
    /// "off in the file" cannot be remembered by the render and forgotten by the
    /// next reader.
    pub(crate) fn branch_label(&self, room: usize) -> Option<String> {
        if !self.prefs.branch {
            return None;
        }
        let name = self.branch.as_deref().filter(|name| !name.is_empty())?;
        fit_branch_label(name, self.deltas, room)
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

/// The branch of `dir` and how far it is from the branch it tracks. Blocking —
/// two processes at most — so it runs on the blocking pool and never in a frame.
///
/// The second question is asked only when the first has an answer, and it is
/// never a `fetch`: the bar reads the refs a fetch already left on this disk, so
/// it costs no network and moves nobody's branch.
fn read_branch(dir: &std::path::Path) -> BarRead {
    let Some(branch) = current_branch(dir) else {
        return BarRead::default();
    };
    let deltas = blazer_core::run_git(
        dir,
        &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
    )
    .ok()
    .and_then(|printed| parse_deltas(&printed))
    .unwrap_or_default();
    BarRead {
        branch: Some(branch),
        deltas,
    }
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
            self.bar.deltas = BranchDeltas::default();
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
            let read = tokio::task::spawn_blocking(move || read_branch(&dir))
                .await
                .unwrap_or_default();
            if let Ok(mut slot) = inbox.lock() {
                *slot = Some(read);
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
        if self.bar.branch == read.branch && self.bar.deltas == read.deltas {
            return false;
        }
        self.bar.branch = read.branch;
        self.bar.deltas = read.deltas;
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
    /// file that says nothing must show the branch: it moved under the composer
    /// (13-12, «rama abajo, que hay hueco ahí»), and the money keeps its place.
    #[test]
    fn absent_means_the_bar_we_already_had() {
        let untouched = BarPrefs::of(&parsed("[connection]\nmode = \"direct\"\n"));
        assert!(untouched.spend, "the spend is on without a file saying so");
        assert!(
            untouched.branch,
            "the branch is on without a file saying so: it rides the mode line now"
        );

        let asked = BarPrefs::of(&parsed("[ui.bar]\nspend = false\nbranch = false\n"));
        assert!(!asked.spend, "`spend = false` takes the money out");
        assert!(!asked.branch, "`branch = false` takes the branch out");

        // One key alone leaves the other where it was: the table is not a pair
        // that has to be written whole.
        let half = BarPrefs::of(&parsed("[ui.bar]\nbranch = false\n"));
        assert!(half.spend, "no `spend`, so the money stays");
        assert!(!half.branch);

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

    /// Lote 135g — the worker asks git the second question too: how far this
    /// branch is from the one it tracks. The remote here is a folder on this
    /// disk, which is the whole point: the bar reads the refs a `fetch` already
    /// left and never fetches itself.
    #[test]
    fn the_worker_counts_the_commits_both_ways_against_the_tracking_branch() {
        let Some((_root, work)) = tracked_clone(2, 1) else {
            return;
        };
        let read = read_branch(&work);
        assert_eq!(read.branch.as_deref(), Some("main"), "{read:?}");
        assert_eq!(
            read.deltas,
            BranchDeltas {
                ahead: 2,
                behind: 1
            },
            "two commits to send and one to bring: {read:?}"
        );

        // A branch nobody published, or a folder that is not a repository: the
        // name when there is one, and no figures at all. Never `↑0 ↓0`.
        let Some(plain) = tiny_repo() else {
            return;
        };
        let read = read_branch(plain.path());
        assert_eq!(read.branch.as_deref(), Some("main"), "{read:?}");
        assert_eq!(
            read.deltas,
            BranchDeltas::default(),
            "no upstream, no figures: {read:?}"
        );

        let elsewhere = tempfile::tempdir().expect("tempdir");
        assert_eq!(read_branch(elsewhere.path()), BarRead::default());
    }

    /// Lote 135g — the two figures are painted whole or not at all, and a zero
    /// is not a figure: `main ↑0 ↓0` would be noise beside a name that already
    /// says everything. `↑2` is "send two", `↓1` is "bring one".
    #[test]
    fn a_figure_that_is_zero_is_not_painted() {
        let at = |ahead, behind| BranchDeltas { ahead, behind }.text();
        assert_eq!(at(0, 0), None, "level with the upstream: the name alone");
        assert_eq!(at(2, 0).as_deref(), Some("↑2"), "only what is ahead");
        assert_eq!(at(0, 1).as_deref(), Some("↓1"), "only what is behind");
        assert_eq!(at(2, 1).as_deref(), Some("↑2 ↓1"), "both, ahead first");
    }

    /// Lote 135g — when the room runs out the figures go first and then the
    /// whole branch: `⎇ fix/lote` is a different branch, so half a name is worse
    /// than no name. Nothing is ever painted cut.
    #[test]
    fn the_figures_go_before_the_name_and_the_name_before_half_of_it() {
        let deltas = BranchDeltas {
            ahead: 2,
            behind: 1,
        };
        // `⎇ main ↑2 ↓1` is twelve columns.
        assert_eq!(
            fit_branch_label("main", deltas, 40).as_deref(),
            Some("⎇ main ↑2 ↓1"),
            "room to spare: everything"
        );
        assert_eq!(
            fit_branch_label("main", deltas, 12).as_deref(),
            Some("⎇ main ↑2 ↓1"),
            "exactly the whole thing still fits"
        );
        assert_eq!(
            fit_branch_label("main", deltas, 11).as_deref(),
            Some("⎇ main"),
            "one column short: the figures go"
        );
        assert_eq!(
            fit_branch_label("main", deltas, 6).as_deref(),
            Some("⎇ main"),
            "the name exactly fits, so it is painted"
        );
        assert_eq!(
            fit_branch_label("main", deltas, 5),
            None,
            "no room for the name: nothing, never `⎇ mai`"
        );
        // The switch is the file's, and it comes before the width: a bar that
        // was told not to paint a branch paints none, however much room it has.
        let mut bar = Bar {
            branch: Some("main".to_string()),
            deltas,
            ..Default::default()
        };
        assert_eq!(
            bar.branch_label(80),
            Some("⎇ main ↑2 ↓1".to_string()),
            "on by default since the branch moved under the composer (13-12)"
        );
        bar.prefs.branch = false;
        assert_eq!(bar.branch_label(80), None, "`branch = false` paints nothing");
        bar.prefs.branch = true;
        bar.branch = None;
        assert_eq!(bar.branch_label(80), None, "nothing read, nothing painted");
    }

    /// The same figures, as git prints them: two numbers separated by a tab,
    /// ahead on the left. Anything else is no answer, so the name is painted
    /// without them rather than with a number nobody counted.
    #[test]
    fn the_figures_are_read_from_what_git_prints() {
        assert_eq!(
            parse_deltas("2\t1"),
            Some(BranchDeltas {
                ahead: 2,
                behind: 1
            })
        );
        assert_eq!(parse_deltas("0\t0"), Some(BranchDeltas::default()));
        assert_eq!(
            parse_deltas("12  34"),
            Some(BranchDeltas {
                ahead: 12,
                behind: 34
            })
        );
        assert_eq!(parse_deltas(""), None);
        assert_eq!(parse_deltas("fatal: no upstream"), None);
        assert_eq!(parse_deltas("2"), None, "one number is not two figures");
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
        std::fs::write(&path, "[ui.bar]\nbranch = false\n").expect("the fixture");
        let _guard = crate::tui::config_paths::test_override::override_client_config_path(path);

        let mut app = App::default();
        assert!(app.tick_bar_task(), "the switch is news: ask for a repaint");
        assert!(
            !app.bar.prefs.branch,
            "read from the file the resolver named"
        );
        assert_eq!(
            app.bar.branch, None,
            "no runtime: nothing was read, so nothing is painted"
        );
    }

    /// Whether this machine has git at all. Without it the fixtures below
    /// return `None` and the tests that need one step aside: no git is not the
    /// business of the bar.
    fn has_git() -> bool {
        std::process::Command::new("git")
            .arg("--version")
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    /// `git` for the fixture, without the machine's own config (the same rule
    /// `app_review`'s fixture follows) and with an identity of its own, so a
    /// commit works on a machine that never configured one.
    fn git_out(dir: &std::path::Path, args: &[&str]) -> Option<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// The same, for the commands whose output nobody reads.
    fn git(dir: &std::path::Path, args: &[&str]) -> bool {
        git_out(dir, args).is_some()
    }

    /// One commit of its own file, so nothing depends on what was there.
    fn commit(dir: &std::path::Path, message: &str) {
        let name = format!("{}.txt", message.replace(' ', "-"));
        std::fs::write(dir.join(name), message).expect("the file the commit adds");
        git(dir, &["add", "-A"]);
        assert!(git(dir, &["commit", "-q", "-m", message]), "{message}");
    }

    /// A repository on `main` with one commit. `None` when this machine has no
    /// git at all, which is not this test's business.
    fn tiny_repo() -> Option<tempfile::TempDir> {
        if !has_git() {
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

    /// A clone whose `main` tracks a branch on a remote that is a folder on
    /// this disk: `ahead` commits here, `behind` commits there, and the
    /// remote-tracking ref moved by hand to what a `fetch` would have left —
    /// the bar never fetches, so the fixture must not need to either.
    ///
    /// `None` when this machine has no git, which is not this test's business.
    fn tracked_clone(
        ahead: usize,
        behind: usize,
    ) -> Option<(tempfile::TempDir, std::path::PathBuf)> {
        if !has_git() {
            return None;
        }
        let root = tempfile::tempdir().expect("tempdir");
        let origin = root.path().join("origin.git");
        std::fs::create_dir(&origin).ok()?;
        if !git(&origin, &["init", "-q", "--bare", "-b", "main"]) {
            return None;
        }
        // The repository that publishes the first commit.
        let seed = root.path().join("seed");
        std::fs::create_dir(&seed).ok()?;
        if !git(&seed, &["init", "-q", "-b", "main"]) {
            return None;
        }
        commit(&seed, "uno");
        let address = origin.to_str()?;
        if !git(&seed, &["remote", "add", "origin", address]) {
            return None;
        }
        if !git(&seed, &["push", "-q", "-u", "origin", "main"]) {
            return None;
        }
        // The clone the bar reads: `clone` is what writes the upstream.
        let work = root.path().join("work");
        if !git(root.path(), &["clone", "-q", address, work.to_str()?]) {
            return None;
        }
        for step in 0..ahead {
            commit(&work, &format!("aqui {step}"));
        }
        for step in 0..behind {
            commit(&seed, &format!("lejos {step}"));
        }
        if behind > 0 {
            if !git(&seed, &["push", "-q", "origin", "main"]) {
                return None;
            }
            let published = git_out(&seed, &["rev-parse", "main"])?;
            if !git(
                &work,
                &["update-ref", "refs/remotes/origin/main", &published],
            ) {
                return None;
            }
        }
        Some((root, work))
    }
}
