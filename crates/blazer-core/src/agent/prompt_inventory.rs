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

/// The base the TUI hands every agent it builds, before the core adds tools,
/// permission mode and role.
fn tui_base_prompt(server_extras: Option<&str>) -> String {
    let profile = blazer_common::PromptProfile {
        assistant_name: "Blazer".into(),
        surface: blazer_common::ClientSurface::Tui,
        workload: blazer_common::PromptWorkload::Coding,
        execution_mode: blazer_common::PromptExecutionMode::Direct,
        additional_instructions: server_extras.map(str::to_string),
        ..Default::default()
    };
    blazer_common::build_system_prompt_with_workspace(&profile, None)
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
        .system_prompt(tui_base_prompt(server_extras))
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

    // The agent designer (DA1): its own prompt, its own manifest, two tools.
    // The server hands it these pieces directly — no `AgentBuilder` — so they
    // are reproduced here the way it composes them, which is what makes the
    // figures in §1.3 of `2026-11-30-disenador-de-agentes.md` checkable.
    section(
        &mut out,
        "Ensamblado · Diseñador de agentes (DA1, borrador vacío)",
        "agent/designer.rs · prompts/designer/agent-designer.md + el borrador",
        &crate::agent::designer::system_prompt("{}"),
    );
    section(
        &mut out,
        "Ensamblado · Diseñador de agentes · bloque de herramientas",
        "tools/system_prompt.rs · solo update_agent_draft y get_agent_draft",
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

    let written = std::fs::write(&path, &out);
    written.expect("write the prompt inventory");
    println!(
        "wrote {} bytes to {}",
        out.len(),
        std::path::Path::new(&path).display()
    );
}
