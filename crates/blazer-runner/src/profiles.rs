//! The first workspace templates ("profiles").
//!
//! A profile is a thin, declarative recipe layered on top of the one runner
//! toolbox image: it picks the relevant toolchain, the bwrap exec profile, a
//! recommended lifecycle (`ephemeral` vs `persistent`), and a chunk of guidance
//! that gets seeded into the workspace as `WORKSPACE.md`. Profiles do **not**
//! change the jail's isolation — every workspace, whatever its profile, sees only
//! its own dirs. They exist so a chat can spin up a purpose-built workspace
//! ("give me a PDF workspace", "clone & investigate this repo") without the agent
//! having to remember which commands the image ships.
//!
//! Kept deliberately static and dependency-free: the catalog is compiled in and
//! exposed over `GET /profiles` so blazer-server / the web UI can list them.

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct Profile {
    /// Stable id used in the API and stored on the workspace meta.
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Lifecycle hint for the caller: "ephemeral" or "persistent".
    pub recommended_kind: &'static str,
    /// bwrap exec profile passed through as `BLAZER_WORKSPACE_EXEC_PROFILE`.
    pub exec_profile: &'static str,
    /// Tools this profile expects from the runner image (for docs + UI).
    pub toolchain: &'static [&'static str],
    /// Human/agent guidance, rendered into the seeded WORKSPACE.md.
    pub guidance: &'static str,
}

impl Profile {
    /// The markdown seeded into `<workspace>/WORKSPACE.md` on creation.
    pub fn guidance_markdown(&self) -> String {
        format!(
            "# Workspace: {title}\n\n\
             {description}\n\n\
             - **Recommended kind:** {kind}\n\
             - **Exec profile:** `{profile}`\n\
             - **Toolchain:** {tools}\n\n\
             {guidance}\n\n\
             ---\n\
             **Layout** — everything you do stays inside this workspace (a bubblewrap\n\
             jail; the rest of the host is invisible):\n\n\
             - `repo/` — git clones live here (read-write)\n\
             - `scratch/` — your working dir and `$HOME` (read-write)\n\
             - `artifacts/` — write final, user-facing deliverables here (PDFs, binaries, reports)\n\
             - `logs/` — command logs\n\
             - `attachments/` — inputs handed to the workspace (read-only)\n",
            title = self.title,
            description = self.description,
            kind = self.recommended_kind,
            profile = self.exec_profile,
            tools = self.toolchain.join(", "),
            guidance = self.guidance,
        )
    }
}

/// The first-class workspace catalog.
pub static PROFILES: &[Profile] = &[
    Profile {
        id: "repo_analysis",
        title: "Repo analysis",
        description: "Clone a repository and investigate the code — grep, read, run, \
                      measure. The bread-and-butter \"clone → poke around\" loop.",
        recommended_kind: "persistent",
        exec_profile: "git_lab",
        toolchain: &["git", "ripgrep (rg)", "fd", "bat", "tree", "cloc", "jq", "less"],
        guidance: "## How to use\n\n\
            1. Clone into `repo/` (the `/clone` endpoint, or `git clone --depth 1 <url>` from `repo/`).\n\
            2. Investigate from `repo/<name>`:\n\
            \x20  - `rg -n \"pattern\"` to search, `fd` to find files, `tree -L 2` for layout.\n\
            \x20  - `cloc .` for a language/size breakdown, `git log --oneline -20` for history.\n\
            3. Keep notes/extracts in `scratch/`; put any report you produce in `artifacts/`.\n\n\
            Network is available (clones, submodules). Nothing you run can see outside this workspace.",
    },
    Profile {
        id: "pdf",
        title: "PDF / documents",
        description: "Author and convert documents to PDF — from Typst or Markdown markup, \
                      or programmatically from Python. No LaTeX install required.",
        recommended_kind: "persistent",
        exec_profile: "docs_lab",
        toolchain: &["typst", "pandoc", "python3", "reportlab", "markdown"],
        guidance: "## How to make a PDF\n\n\
            **From Typst markup (recommended, fast):**\n\
            ```bash\n\
            cat > scratch/doc.typ <<'EOF'\n\
            = My document\n\
            Hello from a Blazer workspace.\n\
            EOF\n\
            typst compile scratch/doc.typ artifacts/doc.pdf\n\
            ```\n\n\
            **From Markdown via pandoc (uses Typst as the PDF engine):**\n\
            ```bash\n\
            pandoc scratch/in.md -o artifacts/out.pdf --pdf-engine=typst\n\
            ```\n\n\
            **Programmatically from Python:**\n\
            ```bash\n\
            python3 - <<'EOF'\n\
            from reportlab.pdfgen import canvas\n\
            c = canvas.Canvas(\"artifacts/hello.pdf\"); c.drawString(72,720,\"Hello PDF\"); c.save()\n\
            EOF\n\
            ```\n\n\
            Always write the finished PDF into `artifacts/` so it can be handed back to the user.",
    },
    Profile {
        id: "node",
        title: "Node / Bun (JS & TS)",
        description: "JavaScript and TypeScript work — run scripts, install packages, \
                      build small projects. Prefers Bun, with Node available as a fallback.",
        recommended_kind: "persistent",
        exec_profile: "general",
        toolchain: &["bun", "node", "npm"],
        guidance: "## How to use\n\n\
            - Prefer **Bun**: `bun init`, `bun add <pkg>`, `bun run <script>`, `bun x <tool>`.\n\
            - Node is also present: `node script.js`, `npm install`.\n\
            - Work in `scratch/` (it is also `$HOME`, so caches land inside the workspace).\n\
            - Network is available for package installs.",
    },
    Profile {
        id: "python",
        title: "Python",
        description: "Python scripting and data work, with the fast uv package manager \
                      for virtualenvs and installs.",
        recommended_kind: "persistent",
        exec_profile: "python_lab",
        toolchain: &["python3", "uv", "pip", "venv"],
        guidance: "## How to use\n\n\
            - Create an env and install fast with **uv**:\n\
            ```bash\n\
            uv venv scratch/.venv && . scratch/.venv/bin/activate\n\
            uv pip install requests pandas\n\
            ```\n\
            - Or just run a script: `python3 scratch/script.py`.\n\
            - `$HOME` is `scratch/`, so the uv/pip caches stay inside the workspace.\n\
            - Network is available for installs.",
    },
    Profile {
        id: "compile",
        title: "Compile (C / C++ / Rust)",
        description: "Compile native code. Ephemeral by design: build artifacts and \
                      downloaded toolchains/crates can be large, so the workspace is meant \
                      to be thrown away after the build. Has network to fetch extra \
                      compilers, headers, or crates on demand.",
        recommended_kind: "ephemeral",
        exec_profile: "general",
        toolchain: &["gcc", "g++", "make", "cargo", "rustc", "+ fetch-on-demand via network"],
        guidance: "## How to use\n\n\
            **C / C++** (gcc/g++ are baked in):\n\
            ```bash\n\
            gcc scratch/main.c -O2 -o artifacts/app && artifacts/app\n\
            g++ scratch/main.cpp -O2 -std=c++20 -o artifacts/app\n\
            ```\n\n\
            **Rust** (cargo/rustc baked in):\n\
            ```bash\n\
            cargo new scratch/proj && cd scratch/proj && cargo build --release\n\
            cp target/release/proj ../../artifacts/\n\
            ```\n\n\
            Need a compiler/target/crate that isn't here? The jail has network — fetch it\n\
            (e.g. `rustup target add ...`, `apt`-less installs via the language's own tool).\n\
            Because this workspace is **ephemeral** it (and its heavy build dirs) gets\n\
            garbage-collected when idle — copy anything you want to keep into `artifacts/`.",
    },
];

/// Look up a profile by id.
pub fn lookup(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_finds_known_profiles_and_rejects_unknown() {
        assert!(lookup("pdf").is_some());
        assert!(lookup("repo_analysis").is_some());
        assert!(lookup("compile").is_some());
        assert!(lookup("does-not-exist").is_none());
    }

    #[test]
    fn compile_profile_is_ephemeral_by_design() {
        assert_eq!(lookup("compile").unwrap().recommended_kind, "ephemeral");
    }

    #[test]
    fn every_profile_renders_nonempty_guidance() {
        for p in PROFILES {
            let md = p.guidance_markdown();
            assert!(md.contains(p.title), "guidance should name the profile");
            assert!(md.contains("artifacts/"), "guidance should point at artifacts/");
        }
    }
}
