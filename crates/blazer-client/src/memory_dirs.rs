//! Where this machine's notes live, what the prompt says about them, and what
//! the memory tools read.
//!
//! One place because two surfaces must not disagree. The TUI has a screen and
//! the host (`blazer run`, the MCP agents) does not, but both run on the same
//! machine for the same person: a note saved in one has to be in the other's
//! prompt, and `memory_save` has to resolve `global` for both (decided
//! 2026-11-30 — the host loads memory always, like the TUI).

use std::path::{Path, PathBuf};

use blazer_common::{MemoryRoot, MemoryScope};

/// The three folders a session reads and writes notes in, all on this machine.
#[derive(Clone, Debug)]
pub(crate) struct MemoryDirs {
    /// `~/.blazer/workspaces/<workspace id>/memory` — this project here.
    pub(crate) workspace: PathBuf,
    /// `~/.blazer/memory/platform/tui` — this instalment's own preferences.
    pub(crate) platform: PathBuf,
    /// `~/.blazer/memory` — every project on this machine.
    pub(crate) global: PathBuf,
}

impl MemoryDirs {
    pub(crate) fn for_workspace(workspace_dir: &Path) -> Self {
        // `blazer_dir()` is the one answer to «where is ~/.blazer»: it honours
        // `BLAZER_HOME` and keeps a test build out of the real one. Built from
        // `home_dir()` here, every test that created its memory directories
        // wrote the person's `~/.blazer/memory/platform/tui`.
        let global = blazer_core::blazer_dir().join("memory");
        let workspace = blazer_core::blazer_workspaces_dir()
            .join(blazer_core::workspace_id_from_path(workspace_dir))
            .join("memory");
        Self {
            platform: global.join("platform").join("tui"),
            global,
            workspace,
        }
    }

    /// Made on the way in: the memory tools report a folder that does not exist
    /// as "not available", and a first save should not need a `mkdir`.
    pub(crate) fn create_all(&self) {
        for dir in [&self.workspace, &self.platform, &self.global] {
            let _ = std::fs::create_dir_all(dir);
        }
    }

    /// The block a session hands `.memory_prompt(..)`: the instruction files
    /// (`AGENTS.md`, `CLAUDE.md`, the managed rules) and the index of the notes
    /// in these folders, workspace first.
    ///
    /// `claude_memory` is the `[ui].claude_code_skills_enabled` switch: it
    /// decides whether `~/.claude/CLAUDE.md` rides along.
    ///
    /// `shared_entries` are the notes of the project's memory **on the server**
    /// (DA6): they used to be left out because `memory_read` only opened files
    /// on this machine, so naming one was naming a file the model would fail to
    /// open. The tool follows `shared:` paths now, so the two memories ride
    /// together and the block says which is which (answer 6: they coexist,
    /// neither replaces the other).
    pub(crate) fn prompt(
        &self,
        workspace_dir: &Path,
        claude_memory: bool,
        shared_entries: &[blazer_common::agentsmd::RemoteMemoryEntry],
    ) -> String {
        blazer_common::build_memory_prompt_with_options(
            Some(workspace_dir),
            &[
                MemoryRoot::new(self.workspace.clone(), MemoryScope::Workspace),
                MemoryRoot::new(self.platform.clone(), MemoryScope::Platform),
                MemoryRoot::new(self.global.clone(), MemoryScope::Global),
            ],
            shared_entries,
            claude_memory,
        )
    }

    /// The `memory` section of the host manifest — what `memory_save`,
    /// `memory_read` and `memory_index` resolve their scopes against.
    ///
    /// `project_root` is the same folder the TUI puts there: without it the
    /// `user`/`project`/`local` scopes answer "not available" on a runtime that
    /// plainly has a project.
    /// `shared` is the project's memory on the server, when this folder is
    /// linked to one: `(server base url, project slug)`. The manifest is what
    /// `memory_index`, `memory_read` and `memory_save` resolve scopes against,
    /// so this is where the extra scope is switched on.
    pub(crate) fn manifest_section(
        &self,
        project_root: &Path,
        shared: Option<(&str, &str)>,
    ) -> serde_json::Value {
        let mut section = serde_json::json!({
            "workspace": self.workspace.display().to_string(),
            "platform": self.platform.display().to_string(),
            "global": self.global.display().to_string(),
            "project_root": project_root.display().to_string(),
        });
        if let Some((base_url, slug)) = shared {
            section["remote"] = serde_json::json!({
                "baseUrl": base_url,
                "scopes": [blazer_core::tools::memory::SHARED_SCOPE],
                "projectScope": format!("project:{slug}"),
            });
        }
        section
    }
}
