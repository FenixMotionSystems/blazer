use std::collections::HashMap;

// Re-export tool types from codex-common (single source of truth)
pub use codex_common::tools::{
    AppSettings, AppToolConfig, BashConfig, BashPermission, PermissionEvaluator, PermissionResult,
    ProjectToolConfig, SecurityRules, ToolType,
};

// Re-export execution types from codex-common protocol (also single source)
pub use codex_common::protocol::{ToolExecution, ToolExecutionResult, ToolMetadata, ToolStatus};

pub mod artifact;
/// Tool implementations
pub mod bash;
pub mod file;
pub mod image;
pub mod parser;
pub mod search;
pub mod system_prompt;
pub mod web;
pub mod workspace;

pub use bash::*;
pub use file::*;
pub use image::*;
pub use parser::*;
pub use search::*;
pub use system_prompt::*;
pub use web::*;

// =============================================================================
// Tool Executor — Routes tool calls to implementations
// =============================================================================

/// Manages tool execution lifecycle
pub struct ToolExecutor {
    timeout_seconds: u64,
    pending_approvals: HashMap<String, ToolExecution>,
    host_capabilities_manifest: Option<String>,
    image_analysis_runtime: Option<image::ImageAnalysisRuntime>,
}

impl ToolExecutor {
    pub fn new(timeout_seconds: u64) -> Self {
        Self {
            timeout_seconds,
            pending_approvals: HashMap::new(),
            host_capabilities_manifest: None,
            image_analysis_runtime: None,
        }
    }

    pub fn new_with_host_capabilities(
        timeout_seconds: u64,
        host_capabilities_manifest: Option<String>,
        image_analysis_runtime: Option<image::ImageAnalysisRuntime>,
    ) -> Self {
        Self {
            timeout_seconds,
            pending_approvals: HashMap::new(),
            host_capabilities_manifest,
            image_analysis_runtime,
        }
    }

    fn outbound_api_allowed(&self) -> bool {
        let Some(manifest) = self.host_capabilities_manifest.as_deref() else {
            return true;
        };

        serde_json::from_str::<serde_json::Value>(manifest)
            .ok()
            .and_then(|value| {
                value
                    .get("backend")
                    .and_then(|backend| backend.get("allowOutboundApi"))
                    .and_then(|value| value.as_bool())
            })
            .unwrap_or(true)
    }

    pub async fn execute(
        &self,
        tool: ToolType,
        args: serde_json::Value,
    ) -> anyhow::Result<ToolExecutionResult> {
        let start = std::time::Instant::now();

        let result = match tool {
            // File operations
            ToolType::ReadFile => file::read_file(&args).await,
            ToolType::WriteFile => file::write_file(&args).await,
            ToolType::EditFile => file::edit_file(&args).await,
            ToolType::ListDir => file::list_dir(&args).await,
            ToolType::MoveFile => file::move_file(&args).await,
            ToolType::CopyFile => file::copy_file(&args).await,

            // Search (Grep and legacy Search both use ripgrep)
            ToolType::Grep | ToolType::Search => search::search(&args).await,

            // Glob: find files by pattern
            ToolType::Glob => search::glob_files(&args).await,
            ToolType::ToolSearch => search::tool_search(&args).await,

            // Terminal
            ToolType::Bash => bash::execute(&args, self.timeout_seconds).await,
            ToolType::Git => bash::execute_git(&args, self.timeout_seconds).await,
            ToolType::WorkspaceExec => {
                workspace::execute(
                    &args,
                    self.timeout_seconds,
                    self.host_capabilities_manifest.as_deref(),
                )
                .await
            }
            ToolType::ArtifactList => {
                artifact::list(&args, self.host_capabilities_manifest.as_deref()).await
            }
            ToolType::ArtifactPublish => {
                artifact::publish(&args, self.host_capabilities_manifest.as_deref()).await
            }

            // Network tools — executed locally when the runtime allows outbound access
            ToolType::WebFetch => {
                if self.outbound_api_allowed() {
                    web::web_fetch(&args).await
                } else {
                    Err(anyhow::anyhow!(
                        "WebFetch is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }
            ToolType::WebSearch => {
                if self.outbound_api_allowed() {
                    web::web_search(&args).await
                } else {
                    Err(anyhow::anyhow!(
                        "WebSearch is disabled in this runtime because outbound API/network tools are not allowed"
                    ))
                }
            }

            ToolType::ImageAnalysis => {
                image::analyze(
                    &args,
                    self.host_capabilities_manifest.as_deref(),
                    self.image_analysis_runtime.as_ref(),
                )
                .await
            }

            // Sub-agent — handled by agent orchestrator, not tool executor
            ToolType::SubAgent => Err(anyhow::anyhow!(
                "SubAgent must be handled by the agent orchestrator"
            )),

            // MCP — handled by agent orchestrator, not tool executor
            ToolType::McpCall => Err(anyhow::anyhow!(
                "McpCall must be handled by the agent orchestrator"
            )),

            // Host/runtime discovery — executed locally by the current host
            ToolType::HostCapabilities => {
                let topic = args
                    .get("topic")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .unwrap_or("all");

                match self.host_capabilities_manifest.as_deref() {
                    Some(manifest) => {
                        let output = if topic.eq_ignore_ascii_case("all") {
                            manifest.to_string()
                        } else {
                            match serde_json::from_str::<serde_json::Value>(manifest) {
                                Ok(value) => {
                                    if let Some(section) = value.get(topic) {
                                        serde_json::to_string_pretty(section)?
                                    } else {
                                        serde_json::to_string_pretty(&serde_json::json!({
                                            "error": format!("unknown host capability topic '{}'", topic),
                                            "available_topics": ["all", "summary", "runtime", "backend", "workspace", "storage", "attachments", "artifacts", "tools", "tool_profiles", "memory", "multimodal", "limits", "git", "policy", "mcp"]
                                        }))?
                                    }
                                }
                                Err(_) => manifest.to_string(),
                            }
                        };
                        Ok(output)
                    }
                    None => Ok(serde_json::to_string_pretty(&serde_json::json!({
                        "runtime": "unknown",
                        "message": "No host capability manifest was provided for this agent run."
                    }))?),
                }
            }

            // Ask user — handled by agent orchestrator, not tool executor
            ToolType::AskUser => Err(anyhow::anyhow!(
                "AskUser must be handled by the agent orchestrator"
            )),

            // Todo tools — handled by agent orchestrator (state lives in TodoList)
            ToolType::TodoCreate
            | ToolType::TodoEdit
            | ToolType::TodoDelete
            | ToolType::TodoComplete
            | ToolType::TodoReorder
            | ToolType::TodoRead => Err(anyhow::anyhow!(
                "Todo tools must be handled by the agent orchestrator"
            )),

            // Code intelligence
            ToolType::Lsp => Err(anyhow::anyhow!("LSP tool not yet implemented")),
        };

        let duration_ms = start.elapsed().as_millis() as u64;

        result.map(|output| ToolExecutionResult {
            success: true,
            output,
            error: None,
            metadata: ToolMetadata {
                duration_ms,
                bytes_read: None,
                bytes_written: None,
                files_affected: vec![],
            },
        })
    }

    pub async fn approve_tool(&mut self, tool_id: &str) -> anyhow::Result<()> {
        if let Some(_execution) = self.pending_approvals.remove(tool_id) {
            // Execute the approved tool
        }
        Ok(())
    }

    pub async fn reject_tool(&mut self, tool_id: &str) -> anyhow::Result<()> {
        self.pending_approvals.remove(tool_id);
        Ok(())
    }

    pub async fn cancel_all(&mut self) -> anyhow::Result<()> {
        self.pending_approvals.clear();
        Ok(())
    }
}
