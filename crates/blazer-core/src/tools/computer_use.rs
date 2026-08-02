use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
// Only the cursor trackers below need this, and they are feature-gated — so the
// import has to carry the same gate or it is either unused or missing.
#[cfg(feature = "computer-use")]
use std::sync::atomic::AtomicI32;

static COMPUTER_USE_ENABLED: AtomicBool = AtomicBool::new(false);

// Last cursor position WE commanded. Wayland omits the real cursor from
// screenshots (and does not expose its position to clients), but mk positions
// the pointer ABSOLUTELY, so after a mouse_move/click we know exactly where it
// is. Screenshots draw a synthetic crosshair here so the model can run its
// move → screenshot → adjust → click loop with visual feedback. Cross-platform:
// mk's own with-cursor capture uses the Windows-only GetCursorPos; this works on
// Wayland too because it uses the coordinate we sent.
#[cfg(feature = "computer-use")]
static CURSOR_X: AtomicI32 = AtomicI32::new(0);
#[cfg(feature = "computer-use")]
static CURSOR_Y: AtomicI32 = AtomicI32::new(0);
#[cfg(feature = "computer-use")]
static CURSOR_KNOWN: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "computer-use")]
fn record_cursor(x: i32, y: i32) {
    CURSOR_X.store(x, Ordering::Relaxed);
    CURSOR_Y.store(y, Ordering::Relaxed);
    CURSOR_KNOWN.store(true, Ordering::Relaxed);
}

#[cfg(feature = "computer-use")]
fn last_cursor() -> Option<(i32, i32)> {
    if CURSOR_KNOWN.load(Ordering::Relaxed) {
        Some((
            CURSOR_X.load(Ordering::Relaxed),
            CURSOR_Y.load(Ordering::Relaxed),
        ))
    } else {
        None
    }
}

/// Draw a high-contrast magenta crosshair + ring at (cx, cy) onto a full-res
/// screenshot, so the commanded cursor position is visible. Sized generously
/// (long arms, a ring) so it survives the later pixel-budget downscale.
#[cfg(feature = "computer-use")]
fn draw_crosshair(img: &mut image::RgbaImage, cx: i32, cy: i32) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let mark = image::Rgba([255u8, 0, 255, 255]);
    let mut put = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && x < w && y < h {
            img.put_pixel(x as u32, y as u32, mark);
        }
    };
    let arm = 42;
    let thick = 3;
    let gap = 8; // leave a hole at the exact point so it isn't obscured
    for d in gap..=arm {
        for t in -thick..=thick {
            put(cx + d, cy + t);
            put(cx - d, cy + t);
            put(cx + t, cy + d);
            put(cx + t, cy - d);
        }
    }
    // Ring so it stands out on busy backgrounds.
    let r = 14.0;
    for deg in 0..720 {
        let a = (deg as f32 * 0.5).to_radians();
        put(
            cx + (r * a.cos()).round() as i32,
            cy + (r * a.sin()).round() as i32,
        );
    }
}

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
    // No caller-supplied destination: fall back to the shared scratch dir so the
    // screenshot lands under the same 7-day retention sweep as every other tool
    // output (see bash::blazer_tmp_dir / cleanup_old_tmp_files).
    crate::tools::bash::blazer_tmp_dir().join(screenshot_filename())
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
        // Lands in the shared scratch dir (~/.blazer/tmp, or the system temp dir
        // when home can't be resolved) — never a caller-controlled location.
        assert!(path.starts_with(crate::tools::bash::blazer_tmp_dir()));
        assert!(path.extension().map_or(false, |e| e == "png"));
    }

    #[test]
    fn default_mouse_button() {
        let args: MouseClickArgs = serde_json::from_str(r#"{"x":100,"y":200}"#).unwrap();
        assert_eq!(args.button, "left");
    }
}

#[cfg(all(test, feature = "computer-use"))]
mod crosshair_tests {
    use super::*;

    #[test]
    fn draw_crosshair_marks_arms_leaves_center_gap_and_never_panics() {
        let black = image::Rgba([0u8, 0, 0, 255]);
        let magenta = image::Rgba([255u8, 0, 255, 255]);
        let mut img = image::RgbaImage::from_pixel(200, 200, black);
        draw_crosshair(&mut img, 100, 100);
        // Arm pixels (beyond the gap) are marked.
        assert_eq!(*img.get_pixel(100 + 20, 100), magenta);
        assert_eq!(*img.get_pixel(100, 100 + 20), magenta);
        // The exact centre is left as a gap so the target isn't obscured.
        assert_eq!(*img.get_pixel(100, 100), black);
        // Drawing at the very edges must clip, not panic.
        draw_crosshair(&mut img, 0, 0);
        draw_crosshair(&mut img, 199, 199);
    }

    #[test]
    fn cursor_tracking_round_trips() {
        record_cursor(640, 480);
        assert_eq!(last_cursor(), Some((640, 480)));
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
        // stack as the standalone mk CLI. Raw = full-resolution PNG: we downscale
        // to the vision budget ourselves just below, so mk must not pre-compress
        // (the quality argument only applies to its JPEG path).
        //
        // Deliberately NOT mk's capture_screen_with_cursor: off Windows it shells
        // out to `xdotool getcursor`, which cannot see the pointer under Wayland.
        // We draw the crosshair ourselves from the position we commanded, which
        // works on every backend — see draw_crosshair below.
        mk::vision::capture_screen(&capture_path, mk::vision::ScreenshotFormat::Raw, 100)?;

        // Cap to the vision pixel budget so we don't ship megapixels the model just
        // downsamples away. Decode with our `image` crate, downscale, overwrite.
        let mut raw = std::fs::read(&capture_path).map_err(|e| {
            anyhow::anyhow!("Failed to read screenshot from {}: {}", capture_path, e)
        })?;

        // Draw the commanded cursor at full resolution (before downscale, so the
        // crosshair scales with the image). Best-effort: if decode/encode fails,
        // ship the plain screenshot rather than error.
        if let Some((cx, cy)) = last_cursor() {
            if let Ok(decoded) = image::load_from_memory(&raw) {
                let mut rgba = decoded.to_rgba8();
                draw_crosshair(&mut rgba, cx, cy);
                let mut buf = std::io::Cursor::new(Vec::new());
                if image::DynamicImage::ImageRgba8(rgba)
                    .write_to(&mut buf, image::ImageFormat::Png)
                    .is_ok()
                {
                    raw = buf.into_inner();
                }
            }
        }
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
    record_cursor(args.x as i32, args.y as i32);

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
    record_cursor(args.x as i32, args.y as i32);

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
