# How Blazer learns

The differentiator: Blazer doesn't just call a model — it **accumulates** two kinds
of durable, file-based knowledge that ride along in every session: **memory** and
**skills**. Both are plain Markdown you can read, edit, and `git diff`. Nothing is a
black box.

## Memory (layered, file-based)

A small **index** (one line per memory) is injected into the system prompt; the full
note is loaded on demand via a tool. Memories are organised in the scopes the memory
tools offer, each with one home:

- **This project**: `project`, kept in `~/.blazer/workspaces/<project>/memory/` and
  never inside the repository. It is one name on every surface: `workspace` is
  the old spelling, still answered for a note written before this, and no longer
  offered.
- **This instalment**: `platform`, `~/.blazer/memory/platform/<surface>/`.
- **Every project**: `global`, `~/.blazer/memory/`.
- **The project's memory on the server**: `shared`, there only when the folder is
  linked to a server project.

The agent writes memories when it learns something durable about you, the project, or
how you want it to work. Because the index is always in context, recall is automatic;
because the bodies are files, you stay in control of what it "knows".

## Skills (self-improving)

A **skill** is a folder `skills/<category>/<name>/` with a `SKILL.md` (YAML frontmatter:
a one-line `description` + a procedure body), optional helper files, and a `stats.json`.
Exactly like memory, a generated `SKILLS.md` index (one line per skill) sits in the
system prompt; the full skill is pulled in on demand. Two layers: **global**
(`~/.blazer/skills/`) and **workspace** (shadows global).

What makes it *self-improving* is a closed loop, not a static library:

1. **Auto-author.** When a non-trivial turn finishes successfully, a lightweight
   reflection asks the model whether a reusable procedure was demonstrated. If so, it
   keeps it as a **proposal** and tells you so — nothing lands in the library until
   you accept it. `skill_proposals` shows the proposal; your Yes on its card is what
   writes the skill, and the agent never says it is saved before that.
2. **Teacher → student.** If the local model gets stuck and escalates to a stronger
   "oracle" model that rescues the turn, the rescue is captured as a skill — the cheap
   local model keeps the expensive model's lesson.
3. **Refine in use.** The agent can append corrections to an existing skill
   (`skill_refine`) as it learns the procedure's edge cases.
4. **Outcome scoring.** The same reflection judges, per skill loaded that turn, whether
   it actually **helped** (`<USED><HELPFUL>…</HELPFUL><UNHELPFUL>…</UNHELPFUL></USED>`)
   and bumps `stats.json`. A user reject/steer counts the loaded skills as failures.
   This is a write-back signal, not retrieval over a frozen corpus.
5. **Prune.** A periodic audit archives skills that consistently fail (e.g. ≥5 uses,
   <25% success). Bad skills don't accumulate.

The net effect: the more you use Blazer on real work, the larger and *better-curated*
its skill set becomes — and every step of that is an auditable file on your disk.

## Why this matters (vs "just RAG" / "just a wrapper")

- It **writes** new knowledge from successful work, it doesn't only retrieve.
- It **scores and prunes** by real outcomes, so quality trends up instead of drifting.
- It runs on **your** model, on **your** machine — the knowledge it builds is yours and
  stays as plain files on your disk. Local-first: the cloud providers are optional and
  yours to pick, not a requirement.

The engine is in `crates/blazer-core/src/agent/skill_reflection.rs` (when to reflect,
what to keep) and `crates/blazer-core/src/skill_proposals.rs` (the proposals you accept
or reject); the tools the model calls are in `crates/blazer-core/src/tools/skills.rs`,
and the prune rule — five uses, under a quarter of them successful — is in
`crates/blazer-core/src/tools/skills_audit.rs`.
