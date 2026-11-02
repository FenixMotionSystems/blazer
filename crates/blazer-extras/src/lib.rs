//! Blazer's extras: the connectors Blazer ships with but that are not core.
//!
//! Each connector lives in its own folder with its code, its guide for the
//! model (`guide.md`) and its tests. The person switches them on and off
//! (web «Conectores», TUI `/extras`; registry in `blazer_common::connectors`),
//! and `blazer-core` only pulls this crate in with its `extras` feature: a
//! Blazer built without it answers "built without extras" instead.
//!
//! This crate depends on `blazer-common` only, never on `blazer-core`, so a
//! connector cannot quietly grow into a core dependency.

pub mod contacts;
pub mod figma;
pub mod github;
pub mod mail;
pub mod storage;
pub mod youtube;

/// What a connector action returns. `blazer-core` turns it into its own result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub success: bool,
    pub output: String,
    pub error: Option<String>,
}

impl ToolResult {
    pub fn ok(output: impl Into<String>) -> Self {
        Self {
            success: true,
            output: output.into(),
            error: None,
        }
    }
}

/// `~/.blazer/tmp`, the same scratch place `blazer-core` uses.
pub fn blazer_tmp_dir() -> std::path::PathBuf {
    dirs::home_dir()
        .map(|h| h.join(".blazer").join("tmp"))
        .unwrap_or_else(std::env::temp_dir)
}
