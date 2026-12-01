//! The agent designer: the chat in the web's agent panel that writes an
//! agent's draft with the person, field by field.
//!
//! It is a web session with a workload of its own (`designer`), its own prompt
//! and exactly two tools. Nothing here is a general assistant: the prompt says
//! what an agent's instructions are added to, and the manifest says which two
//! tools exist, so the prompt the model reads and the tools it can call come
//! from the same place.
//!
//! The text lives in `prompts/designer/agent-designer.md` and is compiled into
//! the binary like the rest of `prompts/`.

use crate::tools::ToolType;

/// The two tools the designer can call: write a field of the draft, and read
/// the draft back.
///
/// Both go through the web, in `AgentProjectPanel`: the server acknowledges the
/// call and the browser is what fills the form (DA2 moves that into the
/// server).
pub const TOOLS: [ToolType; 2] = [ToolType::UpdateAgentDraft, ToolType::GetAgentDraft];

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

/// The system prompt the designer's turn sends: its own file plus the draft it
/// is filling.
///
/// The draft still rides in the system prompt in DA1. That is the cache cost
/// P2 describes, and DA2 takes it out (a server-side draft the model reads with
/// its tools), which is why the composition lives here and not in the server:
/// it is the one thing the two of them must agree on.
pub fn system_prompt(draft_json: &str) -> String {
    format!("{}\n\n## Current draft\n{}", PROMPT.trim_end(), draft_json)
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

        let prompt = system_prompt("{}");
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
        let prompt = system_prompt("{}");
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

    /// The draft the panel sends is shown to the model verbatim, and the prompt
    /// above it stays identical between turns: DA2 removes it from here, so
    /// until then this test is the reminder of what the cache pays.
    #[test]
    fn the_draft_rides_after_the_prompt_untouched() {
        let draft = r#"{"name":"Traductor","instructions":"Traduce al inglés."}"#;
        let prompt = system_prompt(draft);
        assert!(prompt.ends_with(draft), "{prompt}");
        assert!(prompt.contains("## Current draft"));
        assert_eq!(
            prompt.len() - system_prompt("{}").len(),
            draft.len() - "{}".len()
        );
    }
}
