//! The agent designer: the chat in the web's agent panel that writes an
//! agent's draft with the person, field by field.
//!
//! It is a web session with a workload of its own (`designer`), its own prompt
//! and seven tools: the draft in both directions, four ways to read the facts it
//! must not invent, and `test_agent` to try the agent it is building. Nothing
//! here is a general assistant: the prompt says what an agent's instructions are
//! added to, and the manifest says which tools exist, so the prompt the model
//! reads and the tools it can call come from the same place.
//!
//! The text lives in `prompts/designer/agent-designer.md` and is compiled into
//! the binary like the rest of `prompts/`.

use crate::tools::ToolType;

/// The tools the designer can call: write a field of the draft, read it back,
/// read the facts it must not invent — which tools exist, which models this
/// server serves, what the project's documents are called, and which other
/// agents the project already has — and run the draft agent once to see what it
/// does.
///
/// The draft tools run in the server since DA2, and the frame they emit is what
/// fills the form in `AgentProjectPanel`; the reading tools exist because the
/// designer used to guess (`file_read`, `gemma2`) and blocking an invented name
/// blocked nothing (P6, P10, P23). `test_agent` is DA3: the designer checks its
/// work by running it, instead of describing what the agent would do (P16).
pub const TOOLS: [ToolType; 7] = [
    ToolType::UpdateAgentDraft,
    ToolType::GetAgentDraft,
    ToolType::ListAgentTools,
    ToolType::ListModels,
    ToolType::ListProjectKnowledge,
    ToolType::ListProjectAgents,
    ToolType::TestAgent,
];

/// The designer's own prompt, without the draft.
pub const PROMPT: &str = include_str!("../../../../prompts/designer/agent-designer.md");

/// What the designer's turn carries as host capabilities.
///
/// `runtime` is not decoration: without it the generic hint read the manifest
/// as a local agent and told the designer to "use file and git tools directly
/// against projectRoot", with a project root that is not there (P5). The
/// workload is `designer` and not `chat` so the web chat's tool allowlist does
/// not apply — it knows `update_agent_draft` but not `get_agent_draft`, which
/// is half of what the designer has.
pub fn manifest() -> serde_json::Value {
    serde_json::json!({
        "schema": "blazer.host_capabilities/v1",
        "runtime": {
            "surface": "web",
            "workload": "designer",
        },
        "tools": {
            "available": TOOLS
                .iter()
                .map(|tool| {
                    serde_json::json!({
                        "id": tool.name(),
                        "summary": tool.prompt_description(),
                    })
                })
                .collect::<Vec<_>>(),
        },
    })
}

/// The system prompt the designer's turn sends: its own file, and nothing that
/// changes while the conversation goes on.
///
/// In DA1 the draft still rode here, and that is the cache cost P2 describes:
/// the draft changed in almost every turn, so the model server re-read the rest
/// of the prompt and the whole conversation behind it. Since DA2 the draft is a
/// file the server holds, the designer reads it with `get_agent_draft` and
/// writes it with `update_agent_draft`, so this string is the same on the first
/// turn and on the twentieth.
pub fn system_prompt() -> String {
    PROMPT.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 30-11 (DA1): the designer was handed the web chat's whole prompt and
    /// then a section at the end saying it overrode all of it — so three
    /// quarters of every message to it described tools it does not have, and a
    /// tenth existed only to say "ignore the rest" (P1).
    #[test]
    fn the_designer_is_not_handed_the_web_chats_prompt() {
        let web_chat = blazer_common::build_system_prompt_with_workspace(
            &blazer_common::PromptProfile {
                surface: blazer_common::ClientSurface::Web,
                workload: blazer_common::PromptWorkload::Chat,
                ..Default::default()
            },
            None,
        );
        // The control, so the test cannot pass because the web chat changed.
        for in_the_web_chat in ["artifact_publish", "read_file"] {
            assert!(
                web_chat.contains(in_the_web_chat),
                "the control fixture no longer mentions {in_the_web_chat}"
            );
        }

        let prompt = system_prompt();
        for from_the_web_chat in ["artifact_publish", "read_file", "SuperShell", "OVERRIDE"] {
            assert!(
                !prompt.contains(from_the_web_chat),
                "the designer still reads {from_the_web_chat}"
            );
        }
        assert!(
            prompt.len() < 7_000,
            "the designer's prompt is {} characters",
            prompt.len()
        );
    }

    /// What the designer does say, so the test above cannot be satisfied by an
    /// empty file: who it is, that its tools are the two of them, that an agent
    /// with no tools is fine, and that the agent's instructions are added to
    /// Blazer's own prompt (the one thing that stops it writing "sé honesto").
    #[test]
    fn the_designer_says_what_an_agent_is_and_where_its_words_go() {
        let prompt = system_prompt();
        for must_say in [
            "agent designer",
            "update_agent_draft",
            "get_agent_draft",
            "no tools at all is a perfectly good agent",
            "ADDED to Blazer's own prompt",
        ] {
            assert!(prompt.contains(must_say), "the designer never says {must_say}");
        }
    }

    /// The manifest and the tool list are one thing: what the manifest
    /// advertises is exactly what the designer can call, and it is a web
    /// session under its own workload.
    #[test]
    fn the_manifest_advertises_exactly_the_two_tools_as_a_web_designer() {
        let manifest = manifest();
        assert_eq!(manifest["runtime"]["surface"], "web");
        assert_eq!(manifest["runtime"]["workload"], "designer");
        let advertised = manifest["tools"]["available"]
            .as_array()
            .expect("available tools")
            .iter()
            .map(|entry| entry["id"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            advertised,
            TOOLS.iter().map(|tool| tool.name()).collect::<Vec<_>>()
        );
    }

    /// DA2, task 1: the draft used to ride in the system prompt, so it changed
    /// in almost every turn and the model server re-read the whole prompt and
    /// the conversation behind it (P2). The designer's prompt is now the same
    /// string on the first turn and on the twentieth, whatever the draft says.
    ///
    /// Kept as `prompt_is_the_same_whatever_the_draft_holds` rather than a
    /// fingerprint test, because the fingerprint of a constant string is a
    /// constant: this asserts the constant, and the server test asserts that
    /// two turns compose it the same way.
    #[test]
    fn the_prompt_is_the_same_whatever_the_draft_holds() {
        let now = system_prompt();
        assert_eq!(now, system_prompt());
        assert!(
            !now.contains("Current draft") && !now.contains("## Current draft"),
            "the draft must not ride in the prompt any more: {now}"
        );
        assert_eq!(now, PROMPT.trim_end());
    }
}
