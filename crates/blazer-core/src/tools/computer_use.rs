use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

static COMPUTER_USE_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn enable_computer_use() {
    COMPUTER_USE_ENABLED.store(true, Ordering::Relaxed);
}

pub fn disable_computer_use() {
    COMPUTER_USE_ENABLED.store(false, Ordering::Relaxed);
}

pub fn is_computer_use_enabled() -> bool {
    COMPUTER_USE_ENABLED.load(Ordering::Relaxed)
}

// ─── Input types ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct ScreenshotArgs {
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub assets_dir: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MouseMoveArgs {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Deserialize)]
pub struct MouseClickArgs {
    pub x: i32,
    pub y: i32,
    #[serde(default = "default_button")]
    pub button: String,
}

#[derive(Debug, Deserialize)]
pub struct KeyPressArgs {
    pub key: String,
}

#[derive(Debug, Deserialize)]
pub struct TypeTextArgs {
    pub text: String,
}

fn default_button() -> String {
    "left".to_string()
}

// ─── Helpers ────────────────────────────────────────────────────────────────

pub fn png_bytes_to_data_url(bytes: &[u8], name: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let encoded = STANDARD.encode(bytes);
    format!("data:image/png;name={};base64,{}", name, encoded)
}

pub fn screenshot_filename() -> String {
    format!("screenshot-{}.png", uuid::Uuid::new_v4())
}

/// Resolve output path for a screenshot.
/// `assets_dir` should be the SESSION ASSETS ROOT (e.g. `~/.blazer/sessions/abc/assets`),
/// NOT the computer_use subdir — this function appends `computer_use/` automatically.
pub fn resolve_output_path(args: &ScreenshotArgs) -> PathBuf {
    if let Some(p) = &args.output_path {
        return PathBuf::from(p);
    }
    if let Some(base) = &args.assets_dir {
        return PathBuf::from(base)
            .join("computer_use")
            .join(screenshot_filename());
    }
    std::env::temp_dir().join(screenshot_filename())
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_data_url_format() {
        let bytes = b"\x89PNG\r\n\x1a\n";
        let url = png_bytes_to_data_url(bytes, "test.png");
        assert!(url.starts_with("data:image/png;name=test.png;base64,"));
    }

    #[test]
    fn resolve_output_path_explicit() {
        let args = ScreenshotArgs {
            output_path: Some("/tmp/custom.png".to_string()),
            assets_dir: None,
        };
        assert_eq!(resolve_output_path(&args), PathBuf::from("/tmp/custom.png"));
    }

    #[test]
    fn resolve_output_path_assets_dir() {
        let args = ScreenshotArgs {
            output_path: None,
            assets_dir: Some("/home/user/.blazer/sessions/abc/assets".to_string()),
        };
        let path = resolve_output_path(&args);
        assert!(path.starts_with("/home/user/.blazer/sessions/abc/assets/computer_use/"));
        assert!(path.extension().map_or(false, |e| e == "png"));
    }

    #[test]
    fn resolve_output_path_fallback_tmp() {
        let args = ScreenshotArgs {
            output_path: None,
            assets_dir: None,
        };
        let path = resolve_output_path(&args);
        assert!(path.starts_with("/tmp/"));
        assert!(path.extension().map_or(false, |e| e == "png"));
    }

    #[test]
    fn default_mouse_button() {
        let args: MouseClickArgs = serde_json::from_str(r#"{"x":100,"y":200}"#).unwrap();
        assert_eq!(args.button, "left");
    }
}

// ─── Implementations (require `computer-use` feature) ─────────────────────

#[cfg(feature = "computer-use")]
pub async fn take_screenshot(args: serde_json::Value) -> anyhow::Result<String> {
    let args: ScreenshotArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad screenshot args: {}", e))?;

    let output_path = resolve_output_path(&args);

    if let Some(parent) = output_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    // mk's screen capture is blocking and may hold raw OS handles internally.
    // Confine capture + downscale to a blocking thread so this future stays Send.
    let capture_path = output_path.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let capture_path = capture_path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("Screenshot path is not valid UTF-8"))?
            .to_string();

        // Delegate capture to mk so computer_use shares the same desktop-control
        // stack as the standalone mk CLI.
        mk::vision::capture_screen(&capture_path)?;

        // Cap to the vision pixel budget so we don't ship megapixels the model just
        // downsamples away. Decode with our `image` crate, downscale, overwrite.
        let raw = std::fs::read(&capture_path).map_err(|e| {
            anyhow::anyhow!("Failed to read screenshot from {}: {}", capture_path, e)
        })?;
        if let Ok((bytes, _, _)) = crate::tools::screenshot_util::downscale_to_pixel_budget(
            &raw,
            crate::tools::screenshot_util::MAX_SCREENSHOT_PIXELS,
        ) {
            std::fs::write(&capture_path, &bytes).map_err(|e| {
                anyhow::anyhow!("Failed to write screenshot to {}: {}", capture_path, e)
            })?;
        }
        Ok(())
    })
    .await
    .map_err(|e| anyhow::anyhow!("Screenshot task panicked: {}", e))??;

    // Return the path only. `extract_tool_result_images` in the agent lifts it into a
    // vision image block — embedding base64 here would be tokenised as text (a huge
    // token waste) before being stripped again.
    Ok(format!("path: {}", output_path.display()))
}

#[cfg(feature = "computer-use")]
pub async fn mouse_move(args: serde_json::Value) -> anyhow::Result<String> {
    let args: MouseMoveArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad mouse_move args: {}", e))?;

    let backend = mk::input::detect_backend()
        .map_err(|e| anyhow::anyhow!("mk backend detection failed: {}", e))?;
    let backend_name = backend.display_name().to_string();
    backend
        .mouse_move(args.x, args.y, 0)
        .map_err(|e| anyhow::anyhow!("mk mouse_move via {} failed: {}", backend_name, e))?;

    Ok(format!(
        "Mouse moved to ({}, {}) via {}",
        args.x, args.y, backend_name
    ))
}

#[cfg(feature = "computer-use")]
pub async fn mouse_click(args: serde_json::Value) -> anyhow::Result<String> {
    let args: MouseClickArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad mouse_click args: {}", e))?;

    let button = match args.button.as_str() {
        "left" | "right" | "middle" => args.button.as_str(),
        other => {
            return Err(anyhow::anyhow!(
                "Unsupported mouse button '{}'. Expected left, right, or middle.",
                other
            ))
        }
    };

    let backend = mk::input::detect_backend()
        .map_err(|e| anyhow::anyhow!("mk backend detection failed: {}", e))?;
    let backend_name = backend.display_name().to_string();
    backend
        .mouse_click(args.x, args.y, button, 0)
        .map_err(|e| anyhow::anyhow!("mk mouse_click via {} failed: {}", backend_name, e))?;

    Ok(format!(
        "Clicked {} at ({}, {}) via {}",
        args.button, args.x, args.y, backend_name
    ))
}

#[cfg(feature = "computer-use")]
pub async fn key_press(args: serde_json::Value) -> anyhow::Result<String> {
    let args: KeyPressArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad key_press args: {}", e))?;

    let backend = mk::input::detect_backend()
        .map_err(|e| anyhow::anyhow!("mk backend detection failed: {}", e))?;
    let backend_name = backend.display_name().to_string();
    backend
        .press_key(&args.key)
        .map_err(|e| anyhow::anyhow!("mk key_press via {} failed: {}", backend_name, e))?;

    Ok(format!("Key pressed via {}: {}", backend_name, args.key))
}

#[cfg(feature = "computer-use")]
pub async fn type_text(args: serde_json::Value) -> anyhow::Result<String> {
    let args: TypeTextArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad type_text args: {}", e))?;

    let backend = mk::input::detect_backend()
        .map_err(|e| anyhow::anyhow!("mk backend detection failed: {}", e))?;
    let backend_name = backend.display_name().to_string();
    backend
        .type_text(&args.text)
        .map_err(|e| anyhow::anyhow!("mk type_text via {} failed: {}", backend_name, e))?;

    Ok(format!(
        "Typed {} chars via {}",
        args.text.chars().count(),
        backend_name
    ))
}

// ─── Stubs for when feature is not enabled ───────────────────────────────

#[cfg(not(feature = "computer-use"))]
pub async fn take_screenshot(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}

#[cfg(not(feature = "computer-use"))]
pub async fn mouse_move(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}

#[cfg(not(feature = "computer-use"))]
pub async fn mouse_click(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}

#[cfg(not(feature = "computer-use"))]
pub async fn key_press(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}

#[cfg(not(feature = "computer-use"))]
pub async fn type_text(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}
