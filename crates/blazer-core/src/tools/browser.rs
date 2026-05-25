// Placeholder — full implementation in Task 3
use std::sync::atomic::{AtomicBool, Ordering};

static BROWSER_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable_browser() {
    BROWSER_ENABLED.store(true, Ordering::Relaxed);
}

pub fn disable_browser() {
    BROWSER_ENABLED.store(false, Ordering::Relaxed);
}

pub fn is_browser_enabled() -> bool {
    BROWSER_ENABLED.load(Ordering::Relaxed)
}

#[cfg(not(feature = "browser"))]
pub async fn browser_open(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_navigate(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_screenshot(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_click(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_type(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_evaluate(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_content(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_resize(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_console(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}

#[cfg(not(feature = "browser"))]
pub async fn browser_close(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!("browser feature not enabled. Rebuild blazer-core with --features browser"))
}
