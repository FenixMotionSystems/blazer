use crate::build_memory_prompt;
use serde::{Deserialize, Serialize};
use std::path::Path;

const BASE_PROMPT: &str = include_str!("../../../prompts/profiles/base.md");
const WEB_SURFACE_PROMPT: &str = include_str!("../../../prompts/profiles/surfaces/web.md");
const TAURI_SURFACE_PROMPT: &str = include_str!("../../../prompts/profiles/surfaces/tauri.md");
const TUI_SURFACE_PROMPT: &str = include_str!("../../../prompts/profiles/surfaces/tui.md");
const FENIXPAD_SURFACE_PROMPT: &str =
    include_str!("../../../prompts/profiles/surfaces/fenixpad.md");
const BLAZER_REMOTE_SURFACE_PROMPT: &str =
    include_str!("../../../prompts/profiles/surfaces/blazer_remote.md");
const CHAT_WORKLOAD_PROMPT: &str = include_str!("../../../prompts/profiles/workloads/chat.md");
const CODING_WORKLOAD_PROMPT: &str = include_str!("../../../prompts/profiles/workloads/coding.md");
const AUTONOMOUS_WORKLOAD_PROMPT: &str =
    include_str!("../../../prompts/profiles/workloads/autonomous.md");
const FIM_WORKLOAD_PROMPT: &str = include_str!("../../../prompts/profiles/workloads/fim.md");
const SERVER_EXECUTION_PROMPT: &str = include_str!("../../../prompts/profiles/execution/server.md");
const DIRECT_EXECUTION_PROMPT: &str = include_str!("../../../prompts/profiles/execution/direct.md");

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClientSurface {
    Web,
    Tauri,
    Tui,
    FenixPad,
    BlazerRemote,
    #[default]
    Unknown,
}

impl ClientSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Tauri => "tauri",
            Self::Tui => "tui",
            Self::FenixPad => "fenixpad",
            Self::BlazerRemote => "blazer_remote",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptWorkload {
    #[default]
    Chat,
    Coding,
    Autonomous,
    Fim,
}

impl PromptWorkload {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Coding => "coding",
            Self::Autonomous => "autonomous",
            Self::Fim => "fim",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptExecutionMode {
    #[default]
    Server,
    Direct,
}

impl PromptExecutionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Direct => "direct",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptProfile {
    pub assistant_name: String,
    #[serde(default)]
    pub surface: ClientSurface,
    #[serde(default)]
    pub workload: PromptWorkload,
    #[serde(default)]
    pub execution_mode: PromptExecutionMode,
    #[serde(default)]
    pub additional_instructions: Option<String>,
}

impl Default for PromptProfile {
    fn default() -> Self {
        Self {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::Unknown,
            workload: PromptWorkload::Chat,
            execution_mode: PromptExecutionMode::Server,
            additional_instructions: None,
        }
    }
}

impl PromptProfile {
    pub fn build(&self) -> String {
        build_system_prompt(self)
    }

    pub fn build_with_workspace(&self, workspace_root: Option<&Path>) -> String {
        build_system_prompt_with_workspace(self, workspace_root)
    }
}

pub fn build_system_prompt(profile: &PromptProfile) -> String {
    build_system_prompt_with_options(profile, None, true)
}

pub fn build_system_prompt_with_workspace(
    profile: &PromptProfile,
    workspace_root: Option<&Path>,
) -> String {
    build_system_prompt_with_options(profile, workspace_root, true)
}

pub fn build_system_prompt_with_options(
    profile: &PromptProfile,
    workspace_root: Option<&Path>,
    include_memory_prompt: bool,
) -> String {
    // Completion is not a conversation: the core's guidance on talking to a
    // person would only compete with "return the raw continuation".
    if profile.workload == PromptWorkload::Fim {
        return FIM_WORKLOAD_PROMPT.trim().to_string();
    }

    // General to specific: who you are and how to work, then the kind of
    // work, then the app and where it runs. The environment (OS, shell, date)
    // is not repeated here; the tool block carries it.
    let mut sections = vec![render_template(BASE_PROMPT, &profile.assistant_name)];

    sections.push(workload_prompt(profile.workload).to_string());

    let surface_prompt = surface_prompt(profile.surface).trim();
    if !surface_prompt.is_empty() {
        sections.push(surface_prompt.to_string());
    }

    sections.push(execution_prompt(profile.execution_mode).to_string());

    if include_memory_prompt {
        let memory_prompt = build_memory_prompt(workspace_root);
        if !memory_prompt.trim().is_empty() {
            sections.push(format!("Project memory:\n{}", memory_prompt.trim()));
        }
    }

    if let Some(extra) = profile
        .additional_instructions
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        sections.push(format!("Additional host instructions:\n{}", extra));
    }

    sections.join("\n\n")
}

fn render_template(template: &str, assistant_name: &str) -> String {
    template.replace("{{assistant_name}}", assistant_name)
}

fn surface_prompt(surface: ClientSurface) -> &'static str {
    match surface {
        ClientSurface::Web => WEB_SURFACE_PROMPT,
        ClientSurface::Tauri => TAURI_SURFACE_PROMPT,
        ClientSurface::Tui => TUI_SURFACE_PROMPT,
        ClientSurface::FenixPad => FENIXPAD_SURFACE_PROMPT,
        ClientSurface::BlazerRemote => BLAZER_REMOTE_SURFACE_PROMPT,
        ClientSurface::Unknown => "",
    }
}

fn workload_prompt(workload: PromptWorkload) -> &'static str {
    match workload {
        PromptWorkload::Chat => CHAT_WORKLOAD_PROMPT,
        PromptWorkload::Coding => CODING_WORKLOAD_PROMPT,
        PromptWorkload::Autonomous => AUTONOMOUS_WORKLOAD_PROMPT,
        PromptWorkload::Fim => FIM_WORKLOAD_PROMPT,
    }
}

fn execution_prompt(mode: PromptExecutionMode) -> &'static str {
    match mode {
        PromptExecutionMode::Server => SERVER_EXECUTION_PROMPT,
        PromptExecutionMode::Direct => DIRECT_EXECUTION_PROMPT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_includes_identity_surface_and_workload() {
        let prompt = PromptProfile {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::Tui,
            workload: PromptWorkload::Coding,
            execution_mode: PromptExecutionMode::Direct,
            additional_instructions: Some("Be concise.".into()),
        }
        .build();

        assert!(prompt.starts_with("You are Blazer"), "identity comes first");
        let at = |needle: &str| prompt.find(needle).unwrap_or_else(|| panic!("missing {needle}"));
        // General to specific: core, then the kind of work, then the app,
        // then where it runs, then the host's own additions.
        assert!(at("## Working on code") < at("## Surface: terminal"));
        assert!(at("## Surface: terminal") < at("## Where this runs: direct"));
        assert!(at("## Where this runs: direct") < at("Be concise."));
    }

    #[test]
    fn no_surface_tells_the_model_that_anything_goes() {
        // base.md used to end with a "testing environment" note telling every
        // model to "execute freely and assume any operations are allowed" —
        // on every surface, YOLO included.
        for surface in [ClientSurface::Web, ClientSurface::Tui, ClientSurface::BlazerRemote] {
            for workload in [PromptWorkload::Chat, PromptWorkload::Coding, PromptWorkload::Autonomous] {
                let prompt = PromptProfile {
                    assistant_name: "Blazer".into(),
                    surface,
                    workload,
                    execution_mode: PromptExecutionMode::Server,
                    additional_instructions: None,
                }
                .build()
                .to_lowercase();
                assert!(!prompt.contains("assume any operations are allowed"));
                assert!(!prompt.contains("execute freely"));
                assert!(prompt.contains("acting with care"));
            }
        }
    }

    #[test]
    fn chat_and_code_get_their_own_guidance() {
        let build = |workload| {
            PromptProfile {
                assistant_name: "Blazer".into(),
                surface: ClientSurface::Web,
                workload,
                execution_mode: PromptExecutionMode::Server,
                additional_instructions: None,
            }
            .build()
        };
        let chat = build(PromptWorkload::Chat);
        let code = build(PromptWorkload::Coding);
        assert!(chat.contains("## Working in a chat") && !chat.contains("## Working on code"));
        assert!(code.contains("## Working on code") && !code.contains("## Working in a chat"));
    }

    #[test]
    fn fim_prompt_stays_strict() {
        let prompt = PromptProfile {
            assistant_name: "Blazer".into(),
            surface: ClientSurface::FenixPad,
            workload: PromptWorkload::Fim,
            execution_mode: PromptExecutionMode::Server,
            additional_instructions: None,
        }
        .build();

        assert!(prompt.contains("Return only the raw code continuation."));
        assert!(prompt.contains("Do not add markdown"));
        // Completion gets no conversational guidance to compete with that.
        assert!(!prompt.contains("You are Blazer"), "{prompt}");
    }
}
