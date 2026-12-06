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
    let global_memory_dir = crate::blazer_dir().join("memory");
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
    tui_agent(workspace, claude_memory).combined_system_prompt()
}

/// The same agent, still alive, for the tests that have to cut its prompt into
/// pieces (`prompt_breakdown`): the whole only exists once it is built.
///
/// The temp dir the session lives in dies with this function. Nothing calls
/// back into the session — the prompt was built inside — so a test that only
/// reads `combined_system_prompt` is safe.
pub(super) fn tui_agent(workspace: &std::path::Path, claude_memory: bool) -> Agent {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let (event_tx, _event_rx) = mpsc::channel(8);
    let builder = AgentBuilder::new()
        .main_provider(Arc::new(crate::test_support::RecordingProvider::new(
            "prompt-inventory",
        )))
        .session_store_dir(dir.path().to_path_buf())
        .session_id("prompt-inventory".into())
        .system_prompt(tui_base_prompt(Some(workspace)))
        .memory_prompt(tui_memory_prompt(workspace, claude_memory))
        .tool_runtime_hint(tui_runtime_hint(workspace))
        .host_capabilities_manifest(tui_manifest());
    builder.build(event_tx).expect("agent builds")
}

/// The host hint the TUI hands `.tool_runtime_hint(..)`: the direct-mode
/// variant, because server mode only adds a sentence about where the two web
/// tools run and this file measures the prompt both modes share.
fn tui_runtime_hint(workspace: &std::path::Path) -> String {
    format!(
        "Current local TUI workspace/project root: {}. Treat this as the default \
         directory for file, bash, git, memory, and sub-agent work unless the user \
         explicitly gives another path.",
        workspace.display()
    )
}

/// The base the TUI hands every agent it builds, before the core adds tools,
/// permission mode and role. Mirrors `tui/mod.rs`'s `base_system_prompt`, with
/// the workspace the test needs: memory left out, because the memory block
/// arrives on its own through `.memory_prompt(..)`.
///
/// No host extras: server mode only relays the LLM call and the TUI runs its
/// own tools in both modes, so the paragraph that used to live here is gone
/// (B1). With it went the copy this file had to keep in step with
/// `blazer-client`'s — core cannot call the client, and a copy of a text that
/// should not exist is the wrong thing to maintain.
fn tui_base_prompt(workspace: Option<&std::path::Path>) -> String {
    let profile = blazer_common::PromptProfile {
        assistant_name: "Blazer".into(),
        surface: blazer_common::ClientSurface::Tui,
        workload: blazer_common::PromptWorkload::Coding,
        execution_mode: blazer_common::PromptExecutionMode::Direct,
        additional_instructions: None,
        ..Default::default()
    };
    blazer_common::build_system_prompt_with_options(&profile, workspace, false)
}

/// Build an agent the way the TUI does and return the prompt it would send.
fn assembled(configure: impl FnOnce(AgentBuilder) -> AgentBuilder) -> String {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let (event_tx, _event_rx) = mpsc::channel(8);
    let builder = AgentBuilder::new()
        .main_provider(Arc::new(crate::test_support::RecordingProvider::new(
            "prompt-inventory",
        )))
        .session_store_dir(dir.path().to_path_buf())
        .session_id("prompt-inventory".into())
        .system_prompt(tui_base_prompt(None))
        .host_capabilities_manifest(tui_manifest());
    let agent = configure(builder).build(event_tx).expect("agent builds");
    agent.combined_system_prompt()
}

/// The TUI prompt with a chosen permission mode, for the report that says what
/// each mode adds to the same prompt.
pub(super) fn assembled_for_mode(
    workspace: Option<&std::path::Path>,
    mode: PermissionMode,
) -> String {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let (event_tx, _event_rx) = mpsc::channel(8);
    let mut builder = AgentBuilder::new()
        .main_provider(Arc::new(crate::test_support::RecordingProvider::new(
            "prompt-inventory",
        )))
        .session_store_dir(dir.path().to_path_buf())
        .session_id("prompt-inventory".into())
        .system_prompt(tui_base_prompt(workspace))
        .host_capabilities_manifest(tui_manifest());
    if let Some(workspace) = workspace {
        builder = builder
            .memory_prompt(tui_memory_prompt(workspace, true))
            .tool_runtime_hint(tui_runtime_hint(workspace));
    }
    builder
        .permission_mode(mode)
        .build(event_tx)
        .expect("agent builds")
        .combined_system_prompt()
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

#[tokio::test]
#[ignore = "writes a report for a person; run on purpose with BLAZER_PROMPT_DUMP"]
async fn prompt_inventory() {
    let Some(path) = std::env::var_os("BLAZER_PROMPT_DUMP") else {
        panic!("set BLAZER_PROMPT_DUMP to the file to write");
    };
    let _home = crate::test_support::blazer_home_guard();
    let out = render();
    std::fs::write(&path, &out).expect("write the prompt inventory");
    println!(
        "wrote {} bytes to {}",
        out.len(),
        std::path::Path::new(&path).display()
    );
}

/// The whole report as a string, so a test can read what a person reads
/// without writing a file first.
fn render() -> String {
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
        "Ensamblado · Agente principal de la TUI",
        "AgentBuilder con la base de la TUI + manifiesto de la TUI (la misma en los dos modos de conexión)",
        &assembled(|b| b.permission_mode(PermissionMode::Default)),
    );
    section(
        &mut out,
        "Ensamblado · Coordinador de swarm",
        "PermissionMode::Swarm",
        &assembled(|b| b.permission_mode(PermissionMode::Swarm)),
    );
    section(
        &mut out,
        "Ensamblado · Subagente (`sub_agent`, sin swarm)",
        "is_subagent(true)",
        &assembled(|b| {
            b.is_subagent(true)
                .permission_mode(PermissionMode::BypassPermissions)
        }),
    );
    section(
        &mut out,
        "Ensamblado · Miembro de swarm",
        "is_subagent(true) + coordinator_session_id",
        &assembled(|b| {
            b.is_subagent(true)
                .coordinator_session_id("00000000-0000-0000-0000-000000000000".into())
                .permission_mode(PermissionMode::BypassPermissions)
        }),
    );

    // The agent designer (DA1, DA2): its own prompt, its own manifest, and the
    // six tools it has — the draft's two and the four it reads the server's
    // catalogues with. The server hands it these pieces directly — no
    // `AgentBuilder` for the prompt — so they are reproduced here the way it
    // composes them, which is what makes the figures in §1.3 of
    // `2026-11-30-disenador-de-agentes.md` checkable.
    section(
        &mut out,
        "Ensamblado · Diseñador de agentes (DA2, sin borrador)",
        "agent/designer.rs · prompts/designer/agent-designer.md",
        &crate::agent::designer::system_prompt(),
    );
    section(
        &mut out,
        "Ensamblado · Diseñador de agentes · bloque de herramientas",
        "tools/system_prompt.rs · los seis del diseñador, con sus esquemas",
        &crate::tools::build_tool_definitions_for_mode_on(
            None,
            &crate::agent::designer::TOOLS,
            blazer_common::llm::ToolMode::Text,
            "2026-01-01",
        ),
    );
    // The manifest's hint is built in blazer-server
    // (`build_host_capabilities_prompt_hint`); it is one line, and a copy here
    // would go stale the moment that line changes.
    let _ = writeln!(
        out,
        "\n_El servidor añade además la pista del manifiesto del diseñador \
         (`host_capabilities.rs`, una línea: backend + qué herramientas tiene), y nada más: \
         sin prompt del chat web, sin skill, sin espacio en el runner, sin conocimiento.\n_"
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

    out
}

/// What the inventory says the TUI sends has to be what the TUI sends.
///
/// The report used to carry a second TUI entry for server mode, holding a
/// verbatim copy of the relay paragraph from `app_client_config.rs` — a copy
/// core could never check, kept in step by hand. The paragraph is gone, so the
/// copy is gone with it, and one TUI prompt is all there is (B1).
#[test]
fn the_inventory_shows_one_tui_prompt_and_no_relay_paragraph() {
    let _home = crate::test_support::blazer_home_guard();
    let report = render();
    assert!(
        !report.contains("LLM relay"),
        "the inventory still describes the relay to the model"
    );
    assert_eq!(
        report
            .matches("Ensamblado · Agente principal de la TUI")
            .count(),
        1,
        "the TUI has one prompt, not one per connection mode"
    );
}

/// P7, lote 115: the sections that describe the server's sandbox are for the
/// agents that have one. The TUI runs its tools on the person's own machine —
/// `workspace_exec` and `artifact_publish` are not in its list — so the prompt
/// must not describe a sandbox it cannot reach, exactly as `## Canvas` only
/// appears where a canvas is offered. Measured, not assumed: the premise of the
/// proposal was that the TUI's manifest carried those two tools, and it does
/// not (`should_expose_in_prompt` drops them for surface `tui`).
#[test]
fn the_tui_prompt_does_not_describe_a_server_sandbox() {
    let _home = crate::test_support::home_guard();
    let project = tempfile::TempDir::new().expect("project dir");
    let prompt = tui_agent_prompt(project.path(), true);

    assert!(
        !prompt.contains("## Server workspace and published files"),
        "the TUI runs on the person's machine and has no workspace sandbox"
    );
    assert!(
        !prompt.contains("## Canvas (live preview panel)"),
        "canvas is filtered out of the TUI's tool list, and the section goes with it"
    );
    // The counterparts: a surface that does have the sandbox gets the rules.
    let web = crate::tools::system_prompt::prompt_tools_from_host_manifest(
        Some(
            r#"{"runtime":{"surface":"web","workload":"chat"},"tools":{"available":[{"id":"workspace_exec"},{"id":"artifact_publish"}]}}"#,
        ),
        crate::tools::SessionTools::CLOSED,
    );
    assert!(web.contains(&ToolType::WorkspaceExec), "{web:?}");
    assert!(crate::tools::system_prompt::build_tool_definitions(None, &web)
        .contains("## Server workspace and published files"));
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

    // The prompt names the file with the platform's separator, and both
    // spellings are the same claim (lote 130).
    let named = [".claude/CLAUDE.md", r".claude\CLAUDE.md"];
    assert!(
        named.iter().any(|file| on.contains(file)),
        "with the switch on the user memory must be in the prompt"
    );
    assert!(
        !named.iter().any(|file| off.contains(file)),
        "with the switch off no copy of `~/.claude/CLAUDE.md` may survive:\n{off}"
    );
}
