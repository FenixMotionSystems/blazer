//! What `host_capabilities` and `tool_search` say when no server wrote a
//! manifest — the TUI and every embedded run.
//!
//! The prompt tells the model to ask `host_capabilities` about its
//! environment and to call a tool only after `tool_search` has shown it. With
//! no manifest the first answered "runtime: unknown" and the second listed
//! every tool the code knows, offered or not, so neither could be trusted.
//! This builds the same shape the server writes (`tools.available[].id`) from
//! the list the agent was actually given, plus what the server's manifest
//! cannot know about a local run.

use blazer_common::generation::{describe_tiers_for_prompt, GenerationTiersConfig};
use blazer_common::ToolType;
use serde_json::{json, Value};

pub(crate) fn local_manifest(offered: &[ToolType]) -> String {
    let available: Vec<Value> = offered
        .iter()
        .map(|tool| json!({ "id": tool.name() }))
        .collect();
    let mut manifest = json!({
        "runtime": "local",
        "platform": {
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
        },
        "workingDirectory": std::env::current_dir().ok().map(|p| p.display().to_string()),
        "tools": {
            "available": available,
            "note": "These are the tools this agent can call. tool_search(query) shows the schema of any of them.",
        },
    });
    if offered
        .iter()
        .any(|t| matches!(t, ToolType::GenerateImage | ToolType::GenerateVideo))
    {
        // Read now, not when the agent was built: the levels can change
        // mid-session, and this answer should follow them.
        manifest["generation"] = json!({
            "levels": describe_tiers_for_prompt(&GenerationTiersConfig::load()),
        });
    }
    manifest.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolExecutor;

    fn executor_offering(tools: &[ToolType]) -> ToolExecutor {
        let mut executor = ToolExecutor::new();
        executor.set_offered_tools(tools);
        executor
    }

    async fn ask(executor: &ToolExecutor, tool: ToolType, args: Value) -> String {
        executor.execute(tool, args).await.unwrap().output
    }

    #[tokio::test]
    async fn host_capabilities_without_a_server_describes_the_local_run() {
        let executor = executor_offering(&[ToolType::ReadFile, ToolType::HostCapabilities]);
        let all = ask(&executor, ToolType::HostCapabilities, json!({})).await;
        assert!(all.contains("\"runtime\":\"local\""), "{all}");
        assert!(!all.contains("unknown"), "{all}");
    }

    #[tokio::test]
    async fn the_tools_topic_is_exactly_what_was_offered() {
        let executor = executor_offering(&[ToolType::ReadFile, ToolType::GenerateImage]);
        let tools = ask(
            &executor,
            ToolType::HostCapabilities,
            json!({ "topic": "tools" }),
        )
        .await;
        assert!(
            tools.contains("read_file") && tools.contains("generate_image"),
            "{tools}"
        );
        assert!(
            !tools.contains("\"bash\""),
            "a tool that was not offered must not be listed: {tools}"
        );
    }

    #[tokio::test]
    async fn the_generation_topic_exists_only_when_a_generation_tool_does() {
        let with = executor_offering(&[ToolType::GenerateImage]);
        let generation = ask(
            &with,
            ToolType::HostCapabilities,
            json!({ "topic": "generation" }),
        )
        .await;
        assert!(generation.to_lowercase().contains("image"), "{generation}");
        let without = executor_offering(&[ToolType::ReadFile]);
        let missing = ask(
            &without,
            ToolType::HostCapabilities,
            json!({ "topic": "generation" }),
        )
        .await;
        assert!(
            missing.contains("unknown host capability topic"),
            "{missing}"
        );
        assert!(
            missing.contains("available_topics"),
            "it must say which topics do exist: {missing}"
        );
    }

    #[tokio::test]
    async fn tool_search_only_finds_what_this_agent_can_call() {
        let offering = executor_offering(&[ToolType::ToolSearch, ToolType::GenerateImage]);
        let found = ask(&offering, ToolType::ToolSearch, json!({ "query": "image" })).await;
        assert!(found.contains("generate_image"), "{found}");

        let not_offering = executor_offering(&[ToolType::ToolSearch, ToolType::ReadFile]);
        let none = ask(
            &not_offering,
            ToolType::ToolSearch,
            json!({ "query": "image" }),
        )
        .await;
        assert!(!none.contains("generate_image"), "{none}");
    }

    #[tokio::test]
    async fn an_executor_nobody_told_keeps_the_old_behaviour() {
        // Tests and tools that build a bare executor must not change.
        let bare = ToolExecutor::new();
        let out = ask(&bare, ToolType::HostCapabilities, json!({})).await;
        assert!(out.contains("No host capability manifest"), "{out}");
    }

    /// The TUI's own manifest shape (`build_local_host_manifest` in
    /// blazer-client): every tool the code knows, with no session switch
    /// applied to the list.
    fn tui_style_manifest() -> String {
        let available: Vec<_> = ToolType::all()
            .iter()
            .map(|tool| json!({ "id": tool.name() }))
            .collect();
        json!({
            "runtime": { "surface": "tui", "workload": "coding" },
            "tools": { "available": available },
        })
        .to_string()
    }

    fn executor_with_tui_manifest(offered: &[ToolType], switches: crate::tools::SessionTools) -> ToolExecutor {
        let mut executor =
            ToolExecutor::new_with_host_capabilities(Some(tui_style_manifest()), None);
        executor.set_offered_tools(offered);
        executor.set_session_tools(switches);
        executor
    }

    /// Live (lote 261): with code mode closed the TUI's manifest still
    /// announced `run_script`, `tool_search` listed it and `select:` handed
    /// over its whole schema — and the call that followed was refused, because
    /// the session's allowlist never had the tool. The catalog must promise
    /// only what this agent can call.
    #[tokio::test]
    async fn the_catalog_announces_only_what_this_agent_can_call() {
        let executor = executor_with_tui_manifest(
            &[ToolType::ToolSearch, ToolType::ReadFile],
            crate::tools::SessionTools::CLOSED,
        );
        let listing = ask(&executor, ToolType::ToolSearch, json!({})).await;
        assert!(
            !listing.contains("run_script"),
            "a closed door must not be announced in the catalog: {listing}"
        );
        let found = ask(&executor, ToolType::ToolSearch, json!({ "query": "script" })).await;
        assert!(
            !found.contains("run_script"),
            "a keyword search must not offer a closed door: {found}"
        );
        let tools = ask(
            &executor,
            ToolType::HostCapabilities,
            json!({ "topic": "tools" }),
        )
        .await;
        assert!(
            !tools.contains("run_script"),
            "host_capabilities must not advertise a closed door either: {tools}"
        );
    }

    /// The other half of the same live failure: `select:run_script` answered
    /// with the whole schema (a ✓ the model read as «loaded»), and no call
    /// could ever use it. A closed door must be refused with its reason.
    #[tokio::test]
    async fn select_for_a_closed_door_names_the_door() {
        let executor = executor_with_tui_manifest(
            &[ToolType::ToolSearch, ToolType::ReadFile],
            crate::tools::SessionTools::CLOSED,
        );
        let out = ask(
            &executor,
            ToolType::ToolSearch,
            json!({ "query": "select:run_script" }),
        )
        .await;
        assert!(
            !out.contains("\"code\""),
            "the schema of a closed door must not be handed over: {out}"
        );
        assert!(
            out.contains("/tools script"),
            "the refusal must name the door that opens it: {out}"
        );
    }

    /// With the door open the same select: keeps working: the schema is
    /// handed over, because the tool is one this agent can call.
    #[tokio::test]
    async fn select_for_an_open_door_hands_the_schema_over() {
        let executor = executor_with_tui_manifest(
            &[ToolType::ToolSearch, ToolType::RunScript],
            crate::tools::SessionTools {
                run_script: true,
                ..crate::tools::SessionTools::CLOSED
            },
        );
        let out = ask(
            &executor,
            ToolType::ToolSearch,
            json!({ "query": "select:run_script" }),
        )
        .await;
        assert!(
            out.contains("run_script") && out.contains("\"code\""),
            "an offered tool keeps its whole schema: {out}"
        );
    }
}
