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
             - `scratch/` — your working dir and `$HOME` (read-write), and where every\n\
             command STARTS: a bare `x.py` means `scratch/x.py`, and the folders named\n\
             below are one level up (`../repo/`, `../attachments/`)\n\
             - `artifacts/` — write final, user-facing deliverables here (PDFs, binaries, reports)\n\
             - `logs/` — command logs\n\
             - `attachments/` — inputs handed to the workspace (read-only), and NOT\n\
             inside `scratch/`: from the folder where a command starts they are\n\
             `../attachments/`\n\n\
             **Close the loop with vision.** When a result is visual or binary (a PDF, a\n\
             chart, a rendered 3D model, a PCB), don't stop at logs — also write a PNG\n\
             preview into `artifacts/` (e.g. a `vis_*` render, a matplotlib `savefig`, a\n\
             PDF first page). Blazer's vision then *sees* the real output, so the next\n\
             message already reflects what was produced — and \"that's not what I expected\"\n\
             gets caught by the model, not just by you.\n\n\
             ---\n\
             ## What's here\n\n\
             _Maintained by the agent._ Record what this workspace already contains so a\n\
             future visit doesn't re-discover it: cloned repos (and where), installed\n\
             toolchains/venvs, generated artifacts, important scratch files.\n\n\
             - _(nothing recorded yet — fill this in as you set things up)_\n\n\
             ## Known issues / gotchas\n\n\
             _Maintained by the agent._ Things that bit you and how you worked around them\n\
             (a flag that's needed, a package that must be pinned, a path that's odd).\n\n\
             - _(none yet)_\n\n\
             ## Self-improvement log\n\n\
             _Maintained by the agent._ Append a dated line whenever you learn something\n\
             that makes this workspace faster or safer to use next time.\n\n\
             - _(empty)_\n\n\
             > **This file is the workspace's skill.** Treat it like a `SKILL.md`: read it\n\
             > before you start, and keep it current as you work — it is what you (or another\n\
             > agent) will rely on next time instead of re-investigating from scratch.\n",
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
        id: "docs",
        title: "Docs & PDF",
        description: "Author and convert documents across formats (Markdown, HTML, docx, \
                      reStructuredText → PDF/HTML/docx), and produce PDFs. Lean by default \
                      (Typst, no LaTeX); publication-grade LaTeX is an on-demand recipe.",
        recommended_kind: "persistent",
        exec_profile: "docs_lab",
        toolchain: &["md2pdf", "pandoc", "typst", "python3", "reportlab", "markdown", "poppler (vis_pdf)"],
        guidance: "## How to make a document / PDF\n\n\
            **Primary: `md2pdf`** (Markdown → PDF, no LaTeX, no extra engines):\n\
            ```bash\n\
            md2pdf in.md ../artifacts/out.pdf\n\
            # or from stdin:\n\
            cat in.md | md2pdf ../artifacts/out.pdf\n\
            ```\n\n\
            **Convert other formats with pandoc** (HTML/docx/rst → HTML/docx/epub):\n\
            ```bash\n\
            pandoc in.md -o ../artifacts/out.docx    # or html, epub, ...\n\
            # Note: pandoc 2.17 has no usable PDF engine baked — use md2pdf for PDFs.\n\
            ```\n\n\
            **Typst markup directly** (fast, no LaTeX) — remember: text goes in quotes,\n\
            use `justify` only if you want it, and set fonts explicitly:\n\
            ```bash\n\
            printf '#set text(font: \"DejaVu Sans\")\\n= Title\\nHello world.' > doc.typ\n\
            typst compile doc.typ ../artifacts/doc.pdf\n\
            ```\n\n\
            **Programmatic PDF from Python:** `reportlab` (or `markdown` + reportlab for richer layout).\n\
            Do NOT use `#markdown()` in typst unless you paste the content inside it.\n\n\
            **Need real LaTeX** (journals, heavy math)? It's too big to bake —\n\
            without it, stick to md2pdf or typst.\n\n\
            **OCR:** if an OCR endpoint is wired into blazer-server, scanned/handwritten\n\
            inputs can be turned into clean text before you process them — ask for it\n\
            rather than reaching for brittle local OCR.\n\n\
            **See your result:** after producing a PDF, render its first page so vision can\n\
            check it: `vis_pdf ../artifacts/out.pdf ../artifacts/preview` → `../artifacts/preview-1.png`.",
    },
    Profile {
        id: "node",
        title: "Node / Bun (JS & TS)",
        description: "JavaScript and TypeScript work — run scripts, install packages, \
                      build small codebases. Prefers Bun, with Node available as a fallback.",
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
        id: "data",
        title: "Data & notebooks",
        description: "Explore data and make charts — pandas for wrangling, DuckDB for SQL \
                      over files, matplotlib for plots. Pairs with vision: render the chart \
                      and the model sees the actual result.",
        recommended_kind: "persistent",
        exec_profile: "python_lab",
        toolchain: &["python3", "pandas", "duckdb", "matplotlib", "uv"],
        guidance: "## How to use\n\n\
            - Wrangle with **pandas**; query files directly with **DuckDB**:\n\
            ```python\n\
            import duckdb\n\
            duckdb.sql(\"SELECT count(*) FROM 'repo/data/*.csv'\").show()\n\
            ```\n\
            - **Always render the chart to an image** so it lands in `artifacts/` and the\n\
            model's vision can see it (matplotlib's Agg backend needs no display):\n\
            ```python\n\
            import matplotlib; matplotlib.use(\"Agg\")\n\
            import matplotlib.pyplot as plt\n\
            plt.plot([1,2,3]); plt.savefig(\"artifacts/chart.png\", dpi=150)\n\
            ```\n\
            - Need more packages? `uv pip install ...` (network is available).",
    },
    Profile {
        id: "go",
        title: "Go",
        description: "Go development — run, test, and build static binaries with the \
                      official toolchain.",
        recommended_kind: "persistent",
        exec_profile: "general",
        toolchain: &["go", "gofmt"],
        guidance: "## How to use\n\n\
            ```bash\n\
            cd scratch && go mod init demo && go run .            # quick run\n\
            go test ./...                                          # tests\n\
            go build -o ../artifacts/app . && ../artifacts/app     # static binary\n\
            ```\n\
            `GOPATH`/`GOCACHE` default under `$HOME = scratch/`, so module/build caches\n\
            stay inside the workspace. Network is available for `go get`.",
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
        toolchain: &["gcc", "g++", "make", "cmake", "ninja", "pkg-config", "cargo", "rustc", "+ fetch-on-demand via network"],
        guidance: "## How to use\n\n\
            **C / C++** (gcc/g++ are baked in):\n\
            ```bash\n\
            gcc scratch/main.c -O2 -o artifacts/app && artifacts/app\n\
            g++ scratch/main.cpp -O2 -std=c++20 -o artifacts/app\n\
            ```\n\n\
            **CMake / Ninja** (cmake, ninja, pkg-config are baked in). From the project root:\n\
            ```bash\n\
            cmake -S . -B build -G Ninja && cmake --build build && ctest --test-dir build --output-on-failure\n\
            ```\n\n\
            **Rust** (cargo/rustc baked in):\n\
            ```bash\n\
            cargo new scratch/proj && cd scratch/proj && cargo build --release\n\
            cp target/release/proj ../../artifacts/\n\
            ```\n\n\
            **Missing a tool?** There is no apt and no root. Install into the workspace with the\n\
            ecosystem's own tool (`$HOME` is `scratch/`, so every install lands inside it):\n\
            - Python-packaged tools (cmake, ninja, meson, ...): `UV_TOOL_BIN_DIR=$HOME/bin uv tool install <pkg>`, or `pip install --user <pkg>` (goes to `$HOME/.local/bin`).\n\
            - Rust: `cargo install <crate>` (goes to `$HOME/.cargo/bin`); extra targets via `rustup target add <triple>`.\n\
            - Node: `npm config set prefix $HOME/.npm-global && npm i -g <pkg>`, or `BUN_INSTALL=$HOME/.bun bun add -g <pkg>`.\n\
            - Go: `go install <module>@<version>` (goes to `$HOME/go/bin`).\n\
            - Anything else: download a static binary into `scratch/bin/` and `chmod +x` it.\n\
            - Put the bin dirs you use on PATH by appending an `export PATH=...` line to `scratch/.profile`. Login shells read it, so later commands see it without re-exporting.\n\
            - **Record** what you installed and how under *Known issues / gotchas* in this file, so the next visit skips the search.\n\n\
            Network is available for these installs. Because this workspace is **ephemeral** it (and its heavy build dirs) gets\n\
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
        for id in [
            "repo_analysis",
            "docs",
            "node",
            "python",
            "data",
            "go",
            "compile",
        ] {
            assert!(lookup(id).is_some(), "missing profile {id}");
        }
        assert!(lookup("does-not-exist").is_none());
    }

    #[test]
    fn compile_profile_is_ephemeral_by_design() {
        assert_eq!(lookup("compile").unwrap().recommended_kind, "ephemeral");
    }

    #[test]
    fn docs_guidance_uses_paths_relative_to_scratch() {
        let guidance = lookup("docs").unwrap().guidance;
        assert!(guidance.contains("md2pdf in.md ../artifacts/out.pdf"));
        assert!(guidance.contains("cat in.md | md2pdf ../artifacts/out.pdf"));
        assert!(guidance.contains("pandoc in.md -o ../artifacts/out.docx"));
        assert!(guidance.contains("typst compile doc.typ ../artifacts/doc.pdf"));
        assert!(guidance.contains("vis_pdf ../artifacts/out.pdf ../artifacts/preview"));
        assert!(!guidance.contains("md2pdf scratch/in.md artifacts/out.pdf"));
    }

    #[test]
    fn compile_profile_ships_cmake_ninja_pkg_config() {
        let p = lookup("compile").unwrap();
        for tool in ["cmake", "ninja", "pkg-config"] {
            assert!(
                p.toolchain.contains(&tool),
                "compile toolchain missing {tool}"
            );
        }
        assert!(p.guidance.contains(
            "cmake -S . -B build -G Ninja && cmake --build build && ctest --test-dir build --output-on-failure"
        ));
    }

    #[test]
    fn compile_guidance_has_missing_tool_recipe() {
        let md = lookup("compile").unwrap().guidance_markdown();
        assert!(md.contains("**Missing a tool?**"));
        assert!(md.contains("UV_TOOL_BIN_DIR=$HOME/bin uv tool install <pkg>"));
        assert!(md.contains("cargo install <crate>"));
        assert!(md.contains("npm config set prefix $HOME/.npm-global"));
        assert!(md.contains("go install <module>@<version>"));
        assert!(md.contains("scratch/bin/"));
        assert!(md.contains("*Known issues / gotchas*"));
    }

    #[test]
    fn every_profile_renders_nonempty_guidance() {
        for p in PROFILES {
            let md = p.guidance_markdown();
            assert!(md.contains(p.title), "guidance should name the profile");
            assert!(
                md.contains("artifacts/"),
                "guidance should point at artifacts/"
            );
            // 06-12: `cd attachments` and `unzip ../attachments/x.zip` were the
            // first two commands of a session, and both were about a folder
            // that is not where a command starts (lote 148).
            assert!(
                md.contains("`scratch/` — your working dir")
                    && md.contains("command STARTS")
                    && md.contains("`../attachments/`"),
                "guidance should say where a command starts and where the attachments are"
            );
        }
    }
}
