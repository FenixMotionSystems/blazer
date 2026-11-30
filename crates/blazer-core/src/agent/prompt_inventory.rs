//! Render every system prompt Blazer assembles, for a person to read.
//!
//! Asked for 2026-09-17: "deja aquí TODOS los prompts que tenemos". Copying the
//! source would not answer it — the tool block alone is ~240 lines of
//! conditions, so the text a model receives only exists once it is built.
//! This builds real agents with `AgentBuilder` and asks each one for the
//! prompt it would send, so what lands in the file is what the code assembles,
//! not a guess at it.
//!
//! Not part of the suite. Run it on purpose:
//!
//! ```text
//! BLAZER_PROMPT_DUMP=/some/file.md \
//!   cargo test -p blazer-core --lib prompt_inventory -- --ignored --nocapture
//! ```

use super::*;
use std::fmt::Write as _;

/// What the TUI's local host manifest says, reduced to the three fields the
/// tool filter reads (`runtime.surface`, `runtime.workload`, `tools.available`).
/// Mirrors `build_local_host_manifest` in blazer-client: every tool except the
/// canvas pair, and no vision helper (a model that sees natively needs none).
fn tui_manifest() -> String {
    let available = ToolType::all()
        .iter()
        .filter(|tool| {
            !matches!(
                tool,
                ToolType::Canvas | ToolType::CanvasEdit | ToolType::ImageAnalysis
            )
        })
        .map(|tool| serde_json::json!({ "id": tool.name() }))
        .collect::<Vec<_>>();
    serde_json::json!({
        "runtime": { "surface": "tui", "workload": "coding" },
        "tools": { "available": available },
    })
    .to_string()
}

/// The memory folders the TUI hands `build_memory_prompt_with_options`: the
/// workspace's own note folder, the TUI's platform folder and the global one,
/// in that order. Mirrors the block above `base_system_prompt` in
/// `tui/mod.rs`.
fn tui_memory_roots(workspace: &std::path::Path) -> Vec<blazer_common::MemoryRoot> {
    let global_memory_dir = dirs::home_dir()
        .map(|h| h.join(".blazer").join("memory"))
        .unwrap_or_else(|| std::path::PathBuf::from(".blazer/memory"));
    let workspace_memory_dir = crate::blazer_workspaces_dir()
        .join(crate::workspace_id_from_path(workspace))
        .join("memory");
    vec![
        blazer_common::MemoryRoot::new(
            workspace_memory_dir,
            blazer_common::MemoryScope::Workspace,
        ),
        blazer_common::MemoryRoot::new(
            global_memory_dir.join("platform").join("tui"),
            blazer_common::MemoryScope::Platform,
        ),
        blazer_common::MemoryRoot::new(global_memory_dir, blazer_common::MemoryScope::Global),
    ]
}

/// The block the TUI hands `.memory_prompt(..)`: the instruction files and this
/// machine's notes index. `claude_memory` is
/// `App::claude_code_skills_enabled`.
fn tui_memory_prompt(workspace: &std::path::Path, claude_memory: bool) -> String {
    blazer_common::build_memory_prompt_with_options(
        Some(workspace),
        &tui_memory_roots(workspace),
        &[],
        claude_memory,
    )
}

/// What an agent the TUI builds sends to the model, assembled the way
/// `AgentBuilder` does it: the base prompt, then the memory block, then the
/// tool block. This is the shape the double copy of `AGENTS.md` lives in, so
/// the tests below read it whole instead of reading either half.
fn tui_agent_prompt(workspace: &std::path::Path, claude_memory: bool) -> String {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let (event_tx, _event_rx) = mpsc::channel(8);
    let builder = AgentBuilder::new()
        .main_provider(Arc::new(crate::test_support::RecordingProvider::new(
            "prompt-inventory",
        )))
        .session_store_dir(dir.path().to_path_buf())
        .session_id("prompt-inventory".into())
        .system_prompt(tui_base_prompt(None, Some(workspace)))
        .memory_prompt(tui_memory_prompt(workspace, claude_memory))
        .host_capabilities_manifest(tui_manifest());
    builder
        .build(event_tx)
        .expect("agent builds")
        .combined_system_prompt()
}

/// The base the TUI hands every agent it builds, before the core adds tools,
/// permission mode and role. Mirrors `tui/mod.rs`'s `base_system_prompt`, with
/// the workspace the test needs: memory left out, because the memory block
/// arrives on its own through `.memory_prompt(..)`.
fn tui_base_prompt(server_extras: Option<&str>, workspace: Option<&std::path::Path>) -> String {
    let profile = blazer_common::PromptProfile {
        assistant_name: "Blazer".into(),
        surface: blazer_common::ClientSurface::Tui,
        workload: blazer_common::PromptWorkload::Coding,
        execution_mode: blazer_common::PromptExecutionMode::Direct,
        additional_instructions: server_extras.map(str::to_string),
        ..Default::default()
    };
    blazer_common::build_system_prompt_with_options(&profile, workspace, false)
}

/// Build an agent the way the TUI does and return the prompt it would send.
fn assembled(
    configure: impl FnOnce(AgentBuilder) -> AgentBuilder,
    server_extras: Option<&str>,
) -> String {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let (event_tx, _event_rx) = mpsc::channel(8);
    let builder = AgentBuilder::new()
        .main_provider(Arc::new(crate::test_support::RecordingProvider::new(
            "prompt-inventory",
        )))
        .session_store_dir(dir.path().to_path_buf())
        .session_id("prompt-inventory".into())
        .system_prompt(tui_base_prompt(server_extras, None))
        .host_capabilities_manifest(tui_manifest());
    let agent = configure(builder).build(event_tx).expect("agent builds");
    agent.combined_system_prompt()
}

fn section(out: &mut String, title: &str, where_: &str, body: &str) {
    let _ = writeln!(out, "\n## {title}\n");
    let _ = writeln!(
        out,
        "_Dónde: {where_} · {} caracteres, ~{} tokens_\n",
        body.len(),
        body.len() / 4
    );
    // Four backticks: several prompts contain triple-backtick fences of their own.
    let _ = writeln!(out, "````text\n{}\n````", body.trim_end());
}

/// The server-mode paragraph lives in blazer-client, which blazer-core cannot
/// call. Kept verbatim from `app_client_config.rs::current_prompt_profile`; if
/// that text changes, this copy goes stale — which is the whole argument for
/// deleting the paragraph rather than maintaining it (see PENDING_FIXES).
const TUI_SERVER_EXTRAS: &str =
    "LLM relay: your provider API calls are proxied through a Blazer server. \
This is transparent to you — all tools still run locally in the TUI.\n\
Server extras available on top of local capabilities:\n\
- Shared memory: memory files are synced with the web UI and other connected clients.\n\
- Shadow-git: sessions are tracked in a git-backed store on the server for cross-device access.\n\
These extras are additive. Prefer local tools for all file and workspace operations.";

#[tokio::test]
#[ignore = "writes a report for a person; run on purpose with BLAZER_PROMPT_DUMP"]
async fn prompt_inventory() {
    let Some(path) = std::env::var_os("BLAZER_PROMPT_DUMP") else {
        panic!("set BLAZER_PROMPT_DUMP to the file to write");
    };
    let _home = crate::test_support::blazer_home_guard();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Prompts de Blazer\n\nGenerado con `prompt_inventory` (blazer-core) contra el código real. \
         Los apartados «ensamblado» son el prompt de sistema COMPLETO que recibe ese agente; \
         los demás son las piezas sueltas con las que se monta."
    );

    // ---- Assembled: what each kind of agent actually receives ------------
    let _ = writeln!(out, "\n# Parte 1 — Prompts ensamblados\n");

    section(
        &mut out,
        "Ensamblado · Agente principal de la TUI (modo chat, directo)",
        "AgentBuilder con la base de la TUI + manifiesto de la TUI",
        &assembled(|b| b.permission_mode(PermissionMode::Default), None),
    );
    section(
        &mut out,
        "Ensamblado · Agente principal de la TUI (modo chat, SERVER)",
        "igual que el anterior + el párrafo de relay de app_client_config.rs",
        &assembled(
            |b| b.permission_mode(PermissionMode::Default),
            Some(TUI_SERVER_EXTRAS),
        ),
    );
    section(
        &mut out,
        "Ensamblado · Coordinador de swarm",
        "PermissionMode::Swarm",
        &assembled(|b| b.permission_mode(PermissionMode::Swarm), None),
    );
    section(
        &mut out,
        "Ensamblado · Subagente (`sub_agent`, sin swarm)",
        "is_subagent(true)",
        &assembled(
            |b| {
                b.is_subagent(true)
                    .permission_mode(PermissionMode::BypassPermissions)
            },
            None,
        ),
    );
    section(
        &mut out,
        "Ensamblado · Miembro de swarm",
        "is_subagent(true) + coordinator_session_id",
        &assembled(
            |b| {
                b.is_subagent(true)
                    .coordinator_session_id("00000000-0000-0000-0000-000000000000".into())
                    .permission_mode(PermissionMode::BypassPermissions)
            },
            None,
        ),
    );

    // ---- Pieces --------------------------------------------------------
    let _ = writeln!(out, "\n# Parte 2 — Piezas sueltas\n");

    for mode in [
        PermissionMode::Default,
        PermissionMode::Ask,
        PermissionMode::AcceptEdits,
        PermissionMode::BypassPermissions,
        PermissionMode::Plan,
        PermissionMode::Swarm,
    ] {
        section(
            &mut out,
            &format!("Modo de permisos · {mode:?}"),
            "agent/mod.rs · Agent::permission_mode_system_prompt",
            Agent::permission_mode_system_prompt(&mode),
        );
    }

    for (name, definition) in crate::agent_profile::builtin_agent_definitions() {
        section(
            &mut out,
            &format!("Rol de agente · {name}"),
            "agent_profile.rs · builtin_agent_definitions",
            &definition.system_prompt,
        );
    }

    section(
        &mut out,
        "Compactación",
        "compaction.rs · COMPACTION_PROMPT",
        crate::compaction::COMPACTION_PROMPT,
    );

    section(
        &mut out,
        "Aviso de pausa por contexto",
        "agent/doom_loop.rs · turn_paused_notice",
        &super::doom_loop::turn_paused_notice(244_800, 272_000),
    );

    let written = std::fs::write(&path, &out);
    written.expect("write the prompt inventory");
    println!(
        "wrote {} bytes to {}",
        out.len(),
        std::path::Path::new(&path).display()
    );
}

/// A project with an `AGENTS.md` and a home with `~/.claude/CLAUDE.md`: one
/// file for the copy that was doubled, one for the switch that only turned off
/// half of it.
fn project_and_home(home: &std::path::Path) -> tempfile::TempDir {
    let project = tempfile::TempDir::new().expect("project dir");
    std::fs::write(
        project.path().join("AGENTS.md"),
        "# Rules\n\nKeep the suite green.\n",
    )
    .expect("write AGENTS.md");
    std::fs::create_dir_all(home.join(".claude")).expect("create ~/.claude");
    std::fs::write(
        home.join(".claude").join("CLAUDE.md"),
        "# Claude rules\n\nBe brief.\n",
    )
    .expect("write ~/.claude/CLAUDE.md");
    project
}

fn copies_of(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// The TUI asked for the base prompt with memory inside and then handed the
/// memory block again, so `AGENTS.md` reached the model twice — and only one of
/// the two copies obeyed the `~/.claude/CLAUDE.md` switch.
#[test]
fn the_tui_prompt_carries_the_instructions_file_once() {
    let home = crate::test_support::home_guard();
    let project = project_and_home(home.path());
    let heading = format!(
        "Instructions from {}",
        project.path().join("AGENTS.md").display()
    );

    let prompt = tui_agent_prompt(project.path(), true);

    assert_eq!(
        copies_of(&prompt, &heading),
        1,
        "AGENTS.md should reach the model once, from the memory block:\n{prompt}"
    );
}

#[test]
fn the_claude_memory_switch_reaches_the_whole_tui_prompt() {
    let home = crate::test_support::home_guard();
    let project = project_and_home(home.path());

    let on = tui_agent_prompt(project.path(), true);
    let off = tui_agent_prompt(project.path(), false);

    assert!(
        on.contains(".claude/CLAUDE.md"),
        "with the switch on the user memory must be in the prompt"
    );
    assert!(
        !off.contains(".claude/CLAUDE.md"),
        "with the switch off no copy of `~/.claude/CLAUDE.md` may survive:\n{off}"
    );
}
