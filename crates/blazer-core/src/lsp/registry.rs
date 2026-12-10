use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::Result;

use crate::lsp::{client::LspClient, Language};

// =============================================================================
// Global singleton registry
// =============================================================================

static REGISTRY: OnceLock<Mutex<LspRegistry>> = OnceLock::new();

pub fn global_registry() -> &'static Mutex<LspRegistry> {
    REGISTRY.get_or_init(|| Mutex::new(LspRegistry::new(5)))
}

/// Return an LspClient for `(workspace_root, language)`, spawning if needed,
/// and note that `session` is using it. Returns None if the LSP binary is not
/// in PATH.
pub fn get_or_spawn(session: &str, workspace_root: &Path, lang: &Language) -> Option<Arc<LspClient>> {
    let mut reg = global_registry().lock().unwrap();
    reg.get_or_spawn(session, workspace_root, lang)
}

/// The session that asked is over: close the servers nobody else is using.
///
/// Returns how many were closed. Called where a session really ends — the
/// margin leaving, a web session removed — and never on a turn's end: the
/// agent is rebuilt for every turn, and a server killed there would index the
/// project again on the next one.
pub fn release_session(session: &str) -> usize {
    let mut reg = global_registry().lock().unwrap();
    reg.release_session(session)
}

// =============================================================================
// Starting a server
// =============================================================================

/// How a registry starts a server.
///
/// A trait so the registry's own rules — what a server is keyed by, how many
/// live at once, which one goes first — can be tested without a language server
/// installed: the test substitutes a stand-in program. Nothing else in the
/// registry knows how a server is started.
pub trait LspSpawner: Send + Sync {
    /// The program and its arguments that serve `lang`, if it is installed.
    fn command(&self, lang: &Language) -> Option<(&'static str, &'static [&'static str])>;

    /// Start that program on `root`.
    fn spawn(&self, binary: &str, args: &[&str], root: &Path) -> Result<Arc<LspClient>>;
}

/// The real one: whatever `which` finds in PATH.
pub struct SystemSpawner;

impl LspSpawner for SystemSpawner {
    fn command(&self, lang: &Language) -> Option<(&'static str, &'static [&'static str])> {
        lang.server_command()
    }

    fn spawn(&self, binary: &str, args: &[&str], root: &Path) -> Result<Arc<LspClient>> {
        LspClient::spawn(binary, args, root)
    }
}

// =============================================================================
// LspRegistry — LRU of live servers, one per (folder, server)
// =============================================================================

/// What a live server is: the folder it indexes and the program serving it.
///
/// The folder is the decision, never the session. Two sessions working in the
/// same project share one server — one rust-analyzer indexing a repository
/// twice is wasted memory and two answers to the same question — and two
/// projects never share one: a server rooted in A cannot answer about B.
pub type ServerKey = (PathBuf, String);

/// Key of a server: the folder as the filesystem spells it, and the program.
///
/// `canonicalize` folds `/p`, `/p/.` and the symlinked spelling of a folder
/// into one key, so the same project opened twice is one server. A folder that
/// cannot be resolved (it does not exist) keeps the spelling it came with.
pub fn server_key(workspace_root: &Path, server: &str) -> ServerKey {
    let folder = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    (folder, server.to_string())
}

pub struct RegistryEntry {
    pub key: ServerKey,
    pub client: Arc<LspClient>,
    /// The sessions that have asked for this server and not closed yet.
    ///
    /// One project can be worked in by several sessions at once (a margin, a
    /// sub-agent, another panel), and they share the one server. It goes when
    /// the last of them does, never when the first one closes.
    sessions: BTreeSet<String>,
}

pub struct LspRegistry {
    servers: VecDeque<RegistryEntry>,
    max_servers: usize,
    spawner: Arc<dyn LspSpawner>,
}

impl LspRegistry {
    fn new(max_servers: usize) -> Self {
        Self::with_spawner(max_servers, Arc::new(SystemSpawner))
    }

    fn with_spawner(max_servers: usize, spawner: Arc<dyn LspSpawner>) -> Self {
        Self {
            servers: VecDeque::new(),
            max_servers,
            spawner,
        }
    }

    pub fn len(&self) -> usize {
        self.servers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }

    /// Is a server alive for this folder and program?
    pub fn contains(&self, workspace_root: &Path, lang: &Language) -> bool {
        let key = server_key(workspace_root, lang.server_name());
        self.servers.iter().any(|entry| entry.key == key)
    }

    /// The live server for `(workspace_root, lang)`, starting one if there is
    /// none and the program is installed. `None` when it is not.
    ///
    /// `session` is the conversation asking: it is noted on the server so that
    /// closing that session can close what only it was using.
    pub fn get_or_spawn(
        &mut self,
        session: &str,
        workspace_root: &Path,
        lang: &Language,
    ) -> Option<Arc<LspClient>> {
        let key = server_key(workspace_root, lang.server_name());

        // A hit costs nothing — not even the PATH lookup — and marks the server
        // as used, which is what keeps it out of the way of the eviction.
        if let Some(position) = self.servers.iter().position(|entry| entry.key == key) {
            if let Some(mut entry) = self.servers.remove(position) {
                let client = Arc::clone(&entry.client);
                entry.sessions.insert(session.to_string());
                self.servers.push_back(entry);
                return Some(client);
            }
        }

        // Only check PATH availability on a miss.
        let (binary, args) = self.spawner.command(lang)?;

        // Evict the least recently used before this one takes its place.
        self.evict_if_needed();

        match self.spawner.spawn(binary, args, &key.0) {
            Ok(client) => {
                self.servers.push_back(RegistryEntry {
                    key,
                    client: Arc::clone(&client),
                    sessions: BTreeSet::from([session.to_string()]),
                });
                Some(client)
            }
            Err(error) => {
                tracing::warn!(binary, ?error, "failed to spawn LSP server");
                None
            }
        }
    }

    /// `session` is over: forget it everywhere, and close the servers left with
    /// nobody using them. Returns how many were closed.
    ///
    /// Closing by session and not by folder is the whole point: another panel
    /// (or another agent) may be working in the same project, and its server
    /// must outlive the session that closed.
    pub fn release_session(&mut self, session: &str) -> usize {
        let mut closed = 0;
        let mut kept: VecDeque<RegistryEntry> = VecDeque::with_capacity(self.servers.len());
        while let Some(mut entry) = self.servers.pop_front() {
            if !entry.sessions.remove(session) || !entry.sessions.is_empty() {
                kept.push_back(entry);
                continue;
            }
            tracing::debug!(
                lang = entry.key.1,
                root = %entry.key.0.display(),
                "closing the LSP server of a session that ended"
            );
            entry.client.shutdown();
            closed += 1;
        }
        self.servers = kept;
        closed
    }

    /// The sessions using the server for this folder and program, in the order
    /// they first asked for it.
    pub fn sessions_for(&self, workspace_root: &Path, lang: &Language) -> Vec<String> {
        let key = server_key(workspace_root, lang.server_name());
        self.servers
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.sessions.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Close the servers that have gone unused the longest until there is room
    /// for one more. `shutdown` is idempotent, so a client still referenced by
    /// a turn in flight ends cleanly when that turn lets go.
    pub fn evict_if_needed(&mut self) {
        while self.servers.len() >= self.max_servers {
            let Some(evicted) = self.servers.pop_front() else {
                return;
            };
            tracing::debug!(
                lang = evicted.key.1,
                root = %evicted.key.0.display(),
                "evicting LSP server (least recently used)"
            );
            evicted.client.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for a language server: a real process the client can talk to,
    /// which never answers. Unix only — the stand-in is `/bin/sh`.
    #[cfg(unix)]
    struct StandInSpawner {
        started: Mutex<Vec<(PathBuf, String)>>,
        installed: bool,
    }

    #[cfg(unix)]
    impl StandInSpawner {
        fn installed() -> Arc<Self> {
            Arc::new(Self {
                started: Mutex::new(Vec::new()),
                installed: true,
            })
        }

        fn missing() -> Arc<Self> {
            Arc::new(Self {
                started: Mutex::new(Vec::new()),
                installed: false,
            })
        }

        fn started_roots(&self) -> Vec<PathBuf> {
            self.started
                .lock()
                .unwrap()
                .iter()
                .map(|(root, _)| root.clone())
                .collect()
        }
    }

    #[cfg(unix)]
    impl LspSpawner for StandInSpawner {
        fn command(&self, _lang: &Language) -> Option<(&'static str, &'static [&'static str])> {
            self.installed.then_some(("stand-in-lsp", &["--stdio"][..]))
        }

        fn spawn(&self, binary: &str, _args: &[&str], root: &Path) -> Result<Arc<LspClient>> {
            self.started
                .lock()
                .unwrap()
                .push((root.to_path_buf(), binary.to_string()));
            LspClient::spawn("/bin/sh", &["-c", "sleep 30"], root)
        }
    }

    #[test]
    fn registry_entry_key_equality() {
        let key1 = (PathBuf::from("/ws"), Language::Rust);
        let key2 = (PathBuf::from("/ws"), Language::Rust);
        let key3 = (PathBuf::from("/ws"), Language::TypeScript);
        assert_eq!(key1, key2);
        assert_ne!(key1, key3);
    }

    #[cfg(unix)]
    #[test]
    fn two_projects_get_two_servers_each_rooted_in_its_own_folder() {
        let first = tempfile::tempdir().expect("a project folder");
        let second = tempfile::tempdir().expect("another project folder");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(5, spawner.clone());

        let in_first = registry
            .get_or_spawn("sesion-a", first.path(), &Language::Rust)
            .expect("a server for the first project");
        let in_second = registry
            .get_or_spawn("sesion-b", second.path(), &Language::Rust)
            .expect("a server for the second project");

        assert!(
            !Arc::ptr_eq(&in_first, &in_second),
            "two projects must never share a language server"
        );
        assert_eq!(
            in_first.root(),
            first.path().canonicalize().expect("a real folder"),
            "the first server indexes the first project"
        );
        assert_eq!(
            in_second.root(),
            second.path().canonicalize().expect("a real folder"),
            "the second server indexes the second project"
        );
        assert_eq!(registry.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn one_project_reached_through_two_names_is_one_server() {
        let project = tempfile::tempdir().expect("a project folder");
        let elsewhere = tempfile::tempdir().expect("a folder for the link");
        // The same project under a second name, the way a moved folder, a second
        // disk or `~/proyectos` symlinked somewhere else looks from a session's
        // manifest.
        let through_link = elsewhere.path().join("proyecto");
        std::os::unix::fs::symlink(project.path(), &through_link).expect("a symlink to the project");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(5, spawner.clone());

        let plain = registry
            .get_or_spawn("sesion-a", project.path(), &Language::Rust)
            .expect("a server");
        let linked = registry
            .get_or_spawn("sesion-a", &through_link, &Language::Rust)
            .expect("the same server");

        assert!(
            Arc::ptr_eq(&plain, &linked),
            "one project is one server, however its folder is reached"
        );
        assert_eq!(registry.len(), 1);
        assert_eq!(
            spawner.started_roots().len(),
            1,
            "the project must be indexed once, not once per path that reaches it"
        );
        assert_eq!(
            plain.root(),
            project.path().canonicalize().expect("a real folder"),
            "the server indexes the project itself, not the link to it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_cap_closes_the_server_unused_the_longest() {
        let first = tempfile::tempdir().expect("a project folder");
        let second = tempfile::tempdir().expect("a project folder");
        let third = tempfile::tempdir().expect("a project folder");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(2, spawner.clone());

        let in_first = registry
            .get_or_spawn("sesion-a", first.path(), &Language::Rust)
            .expect("a server");
        let in_second = registry
            .get_or_spawn("sesion-b", second.path(), &Language::Rust)
            .expect("a server");
        // Use the first one, so the second is now the oldest.
        registry
            .get_or_spawn("sesion-a", first.path(), &Language::Rust)
            .expect("its own server");
        let in_third = registry
            .get_or_spawn("sesion-c", third.path(), &Language::Rust)
            .expect("a server");

        assert_eq!(registry.len(), 2, "the cap is a cap on live servers");
        assert!(
            in_second.is_shut_down(),
            "the least recently used server is the one that goes"
        );
        assert!(!in_first.is_shut_down(), "a server just used stays");
        assert!(!in_third.is_shut_down(), "the new one stays");
        assert!(!registry.contains(second.path(), &Language::Rust));
    }

    /// 183, §4, lote 4: a session that closes left its language server behind,
    /// indexing a project nobody was looking at until the LRU cap pushed it
    /// out. The one it belonged to goes when it goes — and no other folder's
    /// server goes with it.
    #[cfg(unix)]
    #[test]
    fn closing_a_session_stops_its_server_and_leaves_the_other_folder_alone() {
        let first = tempfile::tempdir().expect("a project folder");
        let second = tempfile::tempdir().expect("another project folder");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(5, spawner.clone());

        let in_first = registry
            .get_or_spawn("sesion-a", first.path(), &Language::Rust)
            .expect("a server for the first project");
        let in_second = registry
            .get_or_spawn("sesion-b", second.path(), &Language::Rust)
            .expect("a server for the second project");

        assert_eq!(
            registry.release_session("sesion-a"),
            1,
            "the server of the session that closed is the one that goes"
        );
        assert!(in_first.is_shut_down(), "its project is nobody's now");
        assert!(
            !in_second.is_shut_down(),
            "the other folder's session is still working: its server must stay"
        );
        assert_eq!(registry.len(), 1);
        assert!(!registry.contains(first.path(), &Language::Rust));
        assert!(registry.contains(second.path(), &Language::Rust));
    }

    /// Two sessions in one project share one server (a margin, a sub-agent,
    /// another panel). Closing one must not pull the ground from under the
    /// other.
    #[cfg(unix)]
    #[test]
    fn two_sessions_in_one_folder_share_their_server_until_both_are_gone() {
        let project = tempfile::tempdir().expect("a project folder");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(5, spawner.clone());

        let mine = registry
            .get_or_spawn("sesion-a", project.path(), &Language::Rust)
            .expect("a server");
        let theirs = registry
            .get_or_spawn("sesion-b", project.path(), &Language::Rust)
            .expect("the same server");
        assert!(Arc::ptr_eq(&mine, &theirs), "one project, one server");
        assert_eq!(
            registry.sessions_for(project.path(), &Language::Rust),
            vec!["sesion-a".to_string(), "sesion-b".to_string()]
        );

        assert_eq!(registry.release_session("sesion-a"), 0);
        assert!(
            !theirs.is_shut_down(),
            "a session closed while another works in the same project"
        );
        assert_eq!(registry.release_session("sesion-b"), 1);
        assert!(theirs.is_shut_down(), "the last session of it is over");
        assert!(registry.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn closing_a_session_nobody_knows_closes_nothing() {
        let project = tempfile::tempdir().expect("a project folder");
        let spawner = StandInSpawner::installed();
        let mut registry = LspRegistry::with_spawner(5, spawner.clone());
        let running = registry
            .get_or_spawn("sesion-a", project.path(), &Language::Rust)
            .expect("a server");

        assert_eq!(registry.release_session("sesion-z"), 0);
        assert!(!running.is_shut_down());
        assert_eq!(registry.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_is_not_installed_leaves_no_entry() {
        let project = tempfile::tempdir().expect("a project folder");
        let spawner = StandInSpawner::missing();
        let mut registry = LspRegistry::with_spawner(2, spawner.clone());

        assert!(registry
            .get_or_spawn("sesion-a", project.path(), &Language::Rust)
            .is_none());
        assert!(
            registry.is_empty(),
            "a program that is not installed is not a server"
        );
        assert!(spawner.started_roots().is_empty());
    }
}
