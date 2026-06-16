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

    // xcap's `Monitor` holds a raw OS handle (`HMONITOR` on Windows) that is `!Send`,
    // and the capture + downscale are blocking work. Confine all of it to a blocking
    // thread; this future captures only `Send` data, so it stays `Send` and can be
    // `tokio::spawn`ed. Holding a `Monitor` across an `.await` would make the whole
    // future non-Send and break compilation on Windows.
    let capture_path = output_path.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        use xcap::Monitor;

        let monitors =
            Monitor::all().map_err(|e| anyhow::anyhow!("Failed to list monitors: {}", e))?;
        let monitor = monitors
            .into_iter()
            .find(|m| m.is_primary().unwrap_or(false))
            .ok_or_else(|| anyhow::anyhow!("No primary monitor found"))?;

        let image = monitor
            .capture_image()
            .map_err(|e| anyhow::anyhow!("Screenshot failed: {}", e))?;

        // xcap writes a full-resolution PNG (with its own bundled image version).
        image.save(&capture_path).map_err(|e| {
            anyhow::anyhow!("Failed to save screenshot to {:?}: {}", capture_path, e)
        })?;

        // Cap to the vision pixel budget so we don't ship megapixels the model just
        // downsamples away. Decode with our `image` crate, downscale, overwrite.
        let raw = std::fs::read(&capture_path).map_err(|e| {
            anyhow::anyhow!("Failed to read screenshot from {:?}: {}", capture_path, e)
        })?;
        if let Ok((bytes, _, _)) = crate::tools::screenshot_util::downscale_to_pixel_budget(
            &raw,
            crate::tools::screenshot_util::MAX_SCREENSHOT_PIXELS,
        ) {
            std::fs::write(&capture_path, &bytes).map_err(|e| {
                anyhow::anyhow!("Failed to write screenshot to {:?}: {}", capture_path, e)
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
    use enigo::{Enigo, Mouse, Settings};

    let args: MouseMoveArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad mouse_move args: {}", e))?;

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow::anyhow!("Enigo init failed: {}", e))?;
    enigo
        .move_mouse(args.x, args.y, enigo::Coordinate::Abs)
        .map_err(|e| anyhow::anyhow!("mouse_move failed: {}", e))?;

    Ok(format!("Mouse moved to ({}, {})", args.x, args.y))
}

#[cfg(feature = "computer-use")]
pub async fn mouse_click(args: serde_json::Value) -> anyhow::Result<String> {
    use enigo::{Button, Enigo, Mouse, Settings};

    let args: MouseClickArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad mouse_click args: {}", e))?;

    let button = match args.button.as_str() {
        "right" => Button::Right,
        "middle" => Button::Middle,
        _ => Button::Left,
    };

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow::anyhow!("Enigo init failed: {}", e))?;
    enigo
        .move_mouse(args.x, args.y, enigo::Coordinate::Abs)
        .map_err(|e| anyhow::anyhow!("mouse_move failed: {}", e))?;
    enigo
        .button(button, enigo::Direction::Click)
        .map_err(|e| anyhow::anyhow!("mouse_click failed: {}", e))?;

    Ok(format!(
        "Clicked {} at ({}, {})",
        args.button, args.x, args.y
    ))
}

#[cfg(feature = "computer-use")]
pub async fn key_press(args: serde_json::Value) -> anyhow::Result<String> {
    use enigo::{Enigo, Key, Keyboard, Settings};

    let args: KeyPressArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad key_press args: {}", e))?;

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow::anyhow!("Enigo init failed: {}", e))?;

    let parts: Vec<&str> = args.key.split('+').collect();
    let mut modifiers: Vec<Key> = Vec::new();
    for m in &parts[..parts.len().saturating_sub(1)] {
        match m.to_lowercase().as_str() {
            "ctrl" | "control" => modifiers.push(Key::Control),
            "alt" => modifiers.push(Key::Alt),
            "shift" => modifiers.push(Key::Shift),
            "meta" | "super" | "win" => modifiers.push(Key::Meta),
            unknown => return Err(anyhow::anyhow!("Unknown modifier key: '{}'", unknown)),
        }
    }

    let main_key = parts.last().copied().unwrap_or("");
    let key = parse_key(main_key);

    for m in &modifiers {
        enigo
            .key(*m, enigo::Direction::Press)
            .map_err(|e| anyhow::anyhow!("Failed to press modifier key: {}", e))?;
    }
    enigo
        .key(key, enigo::Direction::Click)
        .map_err(|e| anyhow::anyhow!("Failed to press key '{}': {}", args.key, e))?;
    for m in modifiers.iter().rev() {
        enigo
            .key(*m, enigo::Direction::Release)
            .map_err(|e| anyhow::anyhow!("Failed to release modifier key: {}", e))?;
    }

    Ok(format!("Key pressed: {}", args.key))
}

#[cfg(feature = "computer-use")]
fn parse_key(s: &str) -> enigo::Key {
    use enigo::Key;
    match s.to_lowercase().as_str() {
// Removed from this history: it came from another project and was rewritten later.
        "space" => Key::Space,
// Removed from this history: it came from another project and was rewritten later.
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
// Removed from this history: it came from another project and was rewritten later.
        other if other.len() == 1 => Key::Unicode(other.chars().next().unwrap()),
        _ => Key::Unicode(s.chars().next().unwrap_or(' ')),
    }
}

#[cfg(feature = "computer-use")]
pub async fn type_text(args: serde_json::Value) -> anyhow::Result<String> {
    use enigo::{Enigo, Keyboard, Settings};

    let args: TypeTextArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad type_text args: {}", e))?;

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow::anyhow!("Enigo init failed: {}", e))?;
    enigo
        .text(&args.text)
        .map_err(|e| anyhow::anyhow!("type_text failed: {}", e))?;

    Ok(format!("Typed {} chars", args.text.len()))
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
