use serde::Deserialize;
use std::path::PathBuf;
// Only the cursor trackers below need these, and they are feature-gated — so
// the imports have to carry the same gate or they are either unused or missing.
#[cfg(feature = "computer-use")]
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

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

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DesktopUiArgs {
    pub action: String,
    pub window: Option<String>,
    pub name: Option<String>,
    pub id: Option<String>,
    pub contains: bool,
    pub regex: bool,
    pub role: Option<String>,
    pub text: Option<String>,
    pub clipboard: bool,
    /// `set-value`: what to write into the control.
    pub value: Option<String>,
    /// `expand`: close the row or the combo box instead of opening it.
    pub collapse: bool,
    /// `drag`: the control to drop onto, by name or by automation id.
    pub to_name: Option<String>,
    pub to_id: Option<String>,
    pub timeout_secs: Option<u64>,
    pub min_idle_secs: Option<u64>,
    pub active_window: Option<String>,
    pub focused: Option<String>,
    /// `window-move`: where the window's top-left corner goes.
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// `window-resize`: how big the window becomes.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// `shot`: the file the control's capture is saved to, like `mk ui shot
    /// --out`.
    pub out: Option<String>,
}

/// A whole Electron window runs to thousands of nodes, most of them unnamed
/// layout. This keeps one tree call from eating the model's context.
#[cfg(feature = "computer-use")]
const DESKTOP_TREE_LINES: usize = 300;
#[cfg(feature = "computer-use")]
const DESKTOP_WAIT_DEFAULT_SECS: u64 = 10;
#[cfg(feature = "computer-use")]
const DESKTOP_WAIT_MAX_SECS: u64 = 60;
#[cfg(feature = "computer-use")]
const DESKTOP_WAIT_INTERVAL_MS: u64 = 250;
/// `mk ui shot`'s own defaults: 8 px of padding around the control's bounds
/// (tolerates shadows) and no zoom.
#[cfg(feature = "computer-use")]
const SHOT_PADDING: u32 = 8;
#[cfg(feature = "computer-use")]
const SHOT_ZOOM: u32 = 1;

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

/// Prefix of a `screenshot` result: the path of the PNG and nothing else. The
/// path carries a fresh uuid every call, so the repeat guard drops the line.
pub(crate) const SCREENSHOT_PATH_PREFIX: &str = "path: ";

/// Whether this line is the screenshot's uuid-named path rather than an answer.
pub(crate) fn is_output_footer(line: &str) -> bool {
    line.trim_start().starts_with(SCREENSHOT_PATH_PREFIX)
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

    fn element(role: &str, name: &str) -> mk::accessibility::UiElement {
        mk::accessibility::UiElement {
            role: role.into(),
            name: name.into(),
            x: 7,
            y: 7,
            width: 1,
            height: 1,
            is_enabled: true,
            is_offscreen: false,
            automation_id: String::new(),
        }
    }

    #[test]
    fn compact_tree_drops_layout_noise_and_applies_filters() {
        let elements = [
            element("section", ""),
            element("button", "Send message"),
            element("edit", "Message input"),
        ];
        let all = compact_tree(&elements, &DesktopUiArgs::default());
        assert_eq!(all.lines().count(), 2, "unnamed nodes are left out: {all}");
        assert!(
            !all.contains("\"x\""),
            "coordinates mislead on Wayland: {all}"
        );

        let buttons = DesktopUiArgs {
            role: Some("BUTTON".into()),
            ..Default::default()
        };
        assert!(compact_tree(&elements, &buttons).contains("Send message"));
        assert!(!compact_tree(&elements, &buttons).contains("Message input"));

        let named = DesktopUiArgs {
            name: Some("message in".into()),
            ..Default::default()
        };
        assert!(compact_tree(&elements, &named).contains("Message input"));

        let none = DesktopUiArgs {
            role: Some("slider".into()),
            ..Default::default()
        };
        assert!(compact_tree(&elements, &none).starts_with("No named controls"));
    }

    #[test]
    fn compact_tree_caps_its_output_and_says_so() {
        let elements: Vec<_> = (0..DESKTOP_TREE_LINES + 5)
            .map(|i| element("button", &format!("b{i}")))
            .collect();
        let out = compact_tree(&elements, &DesktopUiArgs::default());
        assert_eq!(out.lines().count(), DESKTOP_TREE_LINES + 1);
        assert!(out.ends_with("Narrow with role or name.]"), "{out}");
    }

    #[test]
    fn desktop_target_prefers_id_and_honours_match_flags() {
        use mk::accessibility::MatchMode;
        let by_id = DesktopUiArgs {
            action: "click".into(),
            id: Some("btn".into()),
            name: Some("ignored".into()),
            ..Default::default()
        };
        let (query, mode) = desktop_target(&by_id).unwrap();
        assert_eq!(query, "btn");
        assert_eq!(mode, MatchMode::AutomationId);

        let contains = DesktopUiArgs {
            name: Some("send".into()),
            contains: true,
            ..Default::default()
        };
        assert_eq!(desktop_target(&contains).unwrap().1, MatchMode::Contains);

        let empty = DesktopUiArgs {
            action: "click".into(),
            ..Default::default()
        };
        assert!(desktop_target(&empty)
            .unwrap_err()
            .to_string()
            .contains("needs name or id"));
    }

    /// Needs a real desktop. Blocking D-Bus calls must survive inside the app's
    /// tokio runtime, which no unit test can show.
    #[tokio::test]
    #[ignore = "needs a real desktop session"]
    async fn windows_action_works_inside_the_runtime() {
        let out = desktop_ui(serde_json::json!({ "action": "windows" }))
            .await
            .unwrap();
        let windows: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(windows.is_array(), "{out}");
    }

    #[test]
    fn unknown_action_lists_the_valid_ones() {
        let args = DesktopUiArgs {
            action: "explode".into(),
            ..Default::default()
        };
        let error = run_desktop_ui(&args).unwrap_err().to_string();
        assert!(error.contains("Expected windows"), "{error}");
        for action in ["set-value", "double-click", "right-click", "drag"] {
            assert!(error.contains(action), "the message misses {action}: {error}");
        }
    }

    /// The control actions mk 0.7.2 exposes next to `click`: each one has to
    /// refuse a call that lacks its target — or its value, or where to drop —
    /// before it reaches the desktop, so the model is told what is missing
    /// instead of a click landing on the wrong control.
    #[test]
    fn the_control_actions_check_their_arguments_before_the_desktop() {
        for action in [
            "set-value",
            "toggle",
            "expand",
            "double-click",
            "right-click",
            "menu",
            "drag",
        ] {
            let args = DesktopUiArgs {
                action: action.into(),
                ..Default::default()
            };
            let error = run_desktop_ui(&args).unwrap_err().to_string();
            assert!(error.contains("needs name or id"), "{action}: {error}");
        }

        let no_value = DesktopUiArgs {
            action: "set-value".into(),
            name: Some("Zoom".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_value)
            .unwrap_err()
            .to_string()
            .contains("needs value"));

        let no_drop_target = DesktopUiArgs {
            action: "drag".into(),
            name: Some("Card".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_drop_target)
            .unwrap_err()
            .to_string()
            .contains("needs to_name or to_id"));
    }

    #[test]
    fn cursor_tracking_round_trips() {
        record_cursor(640, 480);
        assert_eq!(last_cursor(), Some((640, 480)));
    }

    /// Lote 221: the last of mk's window and clipboard surface joins the tool.
    /// Every one of these refusals has to land BEFORE the desktop is touched —
    /// a move with no coordinates must not fall back to "the active window" and
    /// shift whatever happened to be in front.
    ///
    /// The action table itself is behind the feature, so these three run with
    /// `--features computer-use` like the rest of the desktop tests.
    #[cfg(feature = "computer-use")]
    #[test]
    fn the_window_actions_ask_for_the_window_and_its_geometry_first() {
        for action in ["window-focus", "window-move", "window-resize", "window-close"] {
            let args = DesktopUiArgs {
                action: action.into(),
                ..Default::default()
            };
            let error = run_desktop_ui(&args).unwrap_err().to_string();
            assert!(error.contains("needs window"), "{action}: {error}");
        }

        let no_geometry = DesktopUiArgs {
            action: "window-move".into(),
            window: Some("123".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_geometry)
            .unwrap_err()
            .to_string()
            .contains("needs x and y"));

        let no_size = DesktopUiArgs {
            action: "window-resize".into(),
            window: Some("123".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_size)
            .unwrap_err()
            .to_string()
            .contains("needs width and height"));
    }

    /// `shot` is `mk ui shot`: one control, one file, named by the caller.
    #[cfg(feature = "computer-use")]
    #[test]
    fn a_capture_names_its_file_and_the_control_it_wants() {
        let no_out = DesktopUiArgs {
            action: "shot".into(),
            window: Some("123".into()),
            name: Some("Play".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_out)
            .unwrap_err()
            .to_string()
            .contains("needs out"));

        let no_control = DesktopUiArgs {
            action: "shot".into(),
            window: Some("123".into()),
            out: Some("/tmp/play.png".into()),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_control)
            .unwrap_err()
            .to_string()
            .contains("needs name or id"));
    }

    /// The clipboard is one of the machine's doors out of the process
    /// (`machine_guard`). A test build reports the closed door instead of
    /// reading what the person copied or replacing it.
    #[cfg(feature = "computer-use")]
    #[test]
    fn the_clipboard_is_a_door_the_suite_does_not_open() {
        blazer_common::machine_guard::forget_attempts();
        let read = DesktopUiArgs {
            action: "clipboard-get".into(),
            ..Default::default()
        };
        let error = run_desktop_ui(&read).unwrap_err().to_string();
        assert!(error.contains("test build"), "{error}");
        assert!(
            blazer_common::machine_guard::attempts()
                .contains(&blazer_common::machine_guard::MachineExit::PasteFromClipboard),
            "the closed door is recorded"
        );

        let no_text = DesktopUiArgs {
            action: "clipboard-set".into(),
            ..Default::default()
        };
        assert!(run_desktop_ui(&no_text)
            .unwrap_err()
            .to_string()
            .contains("needs text"));

        blazer_common::machine_guard::forget_attempts();
        let write = DesktopUiArgs {
            action: "clipboard-set".into(),
            text: Some("hola".into()),
            ..Default::default()
        };
        let error = run_desktop_ui(&write).unwrap_err().to_string();
        assert!(error.contains("test build"), "{error}");
        assert!(
            blazer_common::machine_guard::attempts()
                .contains(&blazer_common::machine_guard::MachineExit::CopyToClipboard),
            "the closed door is recorded"
        );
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
    Ok(format!("{SCREENSHOT_PATH_PREFIX}{}", output_path.display()))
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

/// One compact JSON line per control, leaving out unnamed layout nodes.
#[cfg(feature = "computer-use")]
fn compact_tree(elements: &[mk::accessibility::UiElement], args: &DesktopUiArgs) -> String {
    use mk::accessibility::{match_name, MatchMode};

    let mode = if args.regex {
        MatchMode::Regex
    } else {
        MatchMode::Contains
    };
    let rows: Vec<String> = elements
        .iter()
        .filter(|el| !el.name.trim().is_empty() || !el.automation_id.is_empty())
        .filter(|el| {
            args.role
                .as_ref()
                .is_none_or(|role| el.role.eq_ignore_ascii_case(role))
        })
        .filter(|el| {
            args.name
                .as_ref()
                .is_none_or(|name| match_name(&el.name, name, &mode))
        })
        .map(|el| {
            let mut row = serde_json::json!({
                "role": el.role,
                "name": el.name,
                "enabled": el.is_enabled,
                "visible": !el.is_offscreen,
            });
            if !el.automation_id.is_empty() {
                row["id"] = serde_json::json!(el.automation_id);
            }
            row.to_string()
        })
        .collect();
    if rows.is_empty() {
        return "No named controls match. Check the filters or use screenshot.".to_string();
    }
    let total = rows.len();
    let mut out = rows
        .into_iter()
        .take(DESKTOP_TREE_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    if total > DESKTOP_TREE_LINES {
        out.push_str(&format!(
            "\n[{DESKTOP_TREE_LINES} of {total} controls shown. Narrow with role or name.]"
        ));
    }
    out
}

#[cfg(feature = "computer-use")]
fn desktop_target(args: &DesktopUiArgs) -> anyhow::Result<(String, mk::accessibility::MatchMode)> {
    use mk::accessibility::MatchMode;

    if let Some(id) = &args.id {
        return Ok((id.clone(), MatchMode::AutomationId));
    }
    let name = args
        .name
        .clone()
        .ok_or_else(|| anyhow::anyhow!("desktop_ui {} needs name or id", args.action))?;
    let mode = if args.regex {
        MatchMode::Regex
    } else if args.contains {
        MatchMode::Contains
    } else {
        MatchMode::Exact
    };
    Ok((name, mode))
}

#[cfg(feature = "computer-use")]
fn desktop_window(args: &DesktopUiArgs) -> anyhow::Result<String> {
    if let Some(window) = &args.window {
        return Ok(window.clone());
    }
    mk::windows::active_window()
        .map(|window| window.id)
        .map_err(|e| anyhow::anyhow!("No window given and no active window is known: {e}"))
}

/// The window a window action acts on: named, never guessed.
///
/// `desktop_window` falls back to the active one, which is right for reading a
/// control and wrong for a move: the window in front is whatever the person was
/// using a second ago. mk's own `window move`/`resize`/`close` take an id for
/// the same reason.
#[cfg(feature = "computer-use")]
fn named_window(args: &DesktopUiArgs) -> anyhow::Result<String> {
    args.window
        .as_deref()
        .map(str::trim)
        .filter(|window| !window.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "desktop_ui {} needs window: the id from the windows action",
                args.action
            )
        })
}

/// Whether this build must stay inside the process, clipboard included. The
/// barrier lives in `blazer-common`; `cfg!(test)` here is this crate's own test
/// build, which that function cannot see.
#[cfg(feature = "computer-use")]
fn barred_from_the_machine() -> bool {
    cfg!(test) || blazer_common::machine_guard::active()
}

/// The clipboard, read. `mk::output::clipget::read_clipboard` is the same
/// reader `mk clipboard get` prints from, raw and untrimmed.
#[cfg(feature = "computer-use")]
fn read_clipboard_text() -> anyhow::Result<String> {
    if barred_from_the_machine() {
        blazer_common::machine_guard::record(
            blazer_common::machine_guard::MachineExit::PasteFromClipboard,
        );
        anyhow::bail!("the clipboard is not read from a test build");
    }
    mk::output::clipget::read_clipboard()
        .map_err(|e| anyhow::anyhow!("Reading the clipboard failed: {e}"))
}

/// The clipboard, written. mk writes it on Windows (`clipset`, the half `mk
/// paste` uses) and, on Linux and macOS, through the same tools it detects for
/// `mk paste` — without the Ctrl+V that would make this a `type`.
#[cfg(feature = "computer-use")]
fn write_clipboard_text(text: &str) -> anyhow::Result<()> {
    if barred_from_the_machine() {
        blazer_common::machine_guard::record(
            blazer_common::machine_guard::MachineExit::CopyToClipboard,
        );
        anyhow::bail!("the clipboard is not written from a test build");
    }
    #[cfg(target_os = "windows")]
    {
        mk::output::clipset::set_clipboard_text(text)
            .map_err(|e| anyhow::anyhow!("Writing the clipboard failed: {e}"))
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        let mut child = std::process::Command::new("pbcopy")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("pbcopy did not start: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            anyhow::bail!("pbcopy exited with {status}");
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use mk::output::clipboard::{detect_clipboard_tool, ClipboardTool};
        use std::io::Write;
        use std::process::Command;

        let tool = detect_clipboard_tool(mk::input::detect_display_server());
        let mut command = match tool {
            ClipboardTool::WlCopy => Command::new("wl-copy"),
            ClipboardTool::Xclip => {
                let mut command = Command::new("xclip");
                command.args(["-selection", "clipboard"]);
                command
            }
            ClipboardTool::Xsel => {
                let mut command = Command::new("xsel");
                command.args(["--clipboard", "--input"]);
                command
            }
            ClipboardTool::None => anyhow::bail!(
                "No clipboard writer available. Install wl-clipboard (Wayland) or xclip/xsel (X11)."
            ),
        };
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("The clipboard writer did not start: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            anyhow::bail!("The clipboard writer exited with {status}");
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        anyhow::bail!("Writing the clipboard is not implemented on this system")
    }
}

#[cfg(feature = "computer-use")]
fn run_desktop_ui(args: &DesktopUiArgs) -> anyhow::Result<String> {
    use mk::accessibility as ui;
    use std::time::Duration;

    fn json<T: serde::Serialize>(value: &T) -> anyhow::Result<String> {
        Ok(serde_json::to_string(value)?)
    }

    match args.action.as_str() {
        "windows" => json(&mk::windows::list_windows()?),
        "tree" => Ok(compact_tree(
            &ui::ui_tree_for_window(&desktop_window(args)?)?,
            args,
        )),
        "find" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_find(&query, &mode)?)
        }
        "value" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_get_value(&desktop_window(args)?, &query, &mode)?)
        }
        "wait" => {
            let (query, mode) = desktop_target(args)?;
            let secs = args
                .timeout_secs
                .unwrap_or(DESKTOP_WAIT_DEFAULT_SECS)
                .min(DESKTOP_WAIT_MAX_SECS);
            json(&ui::ui_wait(
                &desktop_window(args)?,
                &query,
                &mode,
                Duration::from_secs(secs),
                Duration::from_millis(DESKTOP_WAIT_INTERVAL_MS),
                true,
            )?)
        }
        "check" => json(&mk::check::run(&mk::check::CheckRequest {
            min_idle: args.min_idle_secs.map(Duration::from_secs),
            active_window: args.active_window.clone(),
            focused: args.focused.clone(),
        })),
        "click" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_click(&desktop_window(args)?, &query, &mode)?)
        }
        // The rest of mk's control API — the actions a control needs beyond a
        // plain press — with the same target resolution as `click`.
        "double-click" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_double_click(
                &desktop_window(args)?,
                &query,
                &mode,
            )?)
        }
        "right-click" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_right_click(
                &desktop_window(args)?,
                &query,
                &mode,
            )?)
        }
        "set-value" => {
            let (query, mode) = desktop_target(args)?;
            let value = args
                .value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("desktop_ui set-value needs value: what to write into it")
                })?;
            json(&ui::ui_set_value(
                &desktop_window(args)?,
                &query,
                value,
                &mode,
            )?)
        }
        "toggle" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_toggle(&desktop_window(args)?, &query, &mode)?)
        }
        "expand" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_expand(
                &desktop_window(args)?,
                &query,
                &mode,
                args.collapse,
            )?)
        }
        "menu" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_show_menu(&desktop_window(args)?, &query, &mode)?)
        }
        "drag" => {
            let (query, mode) = desktop_target(args)?;
            // mk matches both ends of a drag with one mode, so naming the drop
            // target by automation id names both that way.
            let (to, mode) = match (args.to_id.as_deref(), args.to_name.as_deref()) {
                (Some(id), _) if !id.trim().is_empty() => {
                    (id.trim().to_string(), ui::MatchMode::AutomationId)
                }
                (_, Some(name)) if !name.trim().is_empty() => (name.trim().to_string(), mode),
                _ => {
                    return Err(anyhow::anyhow!(
                        "desktop_ui drag needs to_name or to_id: where to drop it"
                    ))
                }
            };
            json(&ui::ui_drag(
                &desktop_window(args)?,
                &query,
                &to,
                &mode,
            )?)
        }
        "focus" => {
            let (query, mode) = desktop_target(args)?;
            json(&ui::ui_focus(&desktop_window(args)?, &query, &mode)?)
        }
        // mk's window actions, under its own verbs: `window focus`, `move`,
        // `resize`, `close`. Best-effort per system, and always by id.
        "window-focus" => {
            let window = named_window(args)?;
            mk::windows::focus_window(&window)?;
            json(&serde_json::json!({ "ok": true, "window": window }))
        }
        "window-move" => {
            let window = named_window(args)?;
            let (x, y) = match (args.x, args.y) {
                (Some(x), Some(y)) => (x, y),
                _ => {
                    return Err(anyhow::anyhow!(
                        "desktop_ui window-move needs x and y: where the window goes"
                    ))
                }
            };
            mk::windows::move_window(&window, x, y)?;
            json(&serde_json::json!({ "ok": true, "window": window, "x": x, "y": y }))
        }
        "window-resize" => {
            let window = named_window(args)?;
            let (width, height) = match (args.width, args.height) {
                (Some(width), Some(height)) => (width, height),
                _ => {
                    return Err(anyhow::anyhow!(
                        "desktop_ui window-resize needs width and height: how big it becomes"
                    ))
                }
            };
            mk::windows::resize_window(&window, width, height)?;
            json(&serde_json::json!({
                "ok": true,
                "window": window,
                "width": width,
                "height": height
            }))
        }
        "window-close" => {
            let window = named_window(args)?;
            mk::windows::close_window(&window)?;
            json(&serde_json::json!({ "ok": true, "window": window }))
        }
        // `mk ui shot`: the window's capture, cropped to the control's bounds,
        // with mk's own defaults for the padding and the zoom.
        "shot" => {
            let (query, mode) = desktop_target(args)?;
            let out = args
                .out
                .as_deref()
                .map(str::trim)
                .filter(|out| !out.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("desktop_ui shot needs out: where to save the image")
                })?;
            let control = ui::ui_shot(
                &desktop_window(args)?,
                &query,
                &mode,
                out,
                SHOT_PADDING,
                SHOT_ZOOM,
            )?;
            json(&serde_json::json!({ "path": out, "control": control }))
        }
        // `mk clipboard get` and the write half of `mk paste`.
        "clipboard-get" => read_clipboard_text(),
        "clipboard-set" => {
            let text = args
                .text
                .as_deref()
                .map(str::trim_end)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("desktop_ui clipboard-set needs text: what to put there")
                })?;
            write_clipboard_text(text)?;
            json(&serde_json::json!({ "ok": true, "chars": text.chars().count() }))
        }
        "type" => {
            let (query, mode) = desktop_target(args)?;
            let text = args
                .text
                .as_deref()
                .ok_or_else(|| anyhow::anyhow!("desktop_ui type needs text"))?;
            json(&ui::ui_type(
                &desktop_window(args)?,
                &query,
                &mode,
                text,
                args.clipboard,
            )?)
        }
        other => Err(anyhow::anyhow!(
            "Unknown desktop_ui action '{other}'. Expected windows, tree, find, value, wait, check, \
             click, double-click, right-click, focus, type, set-value, toggle, expand, menu, drag, \
             window-focus, window-move, window-resize, window-close, shot, clipboard-get or \
             clipboard-set."
        )),
    }
}

#[cfg(feature = "computer-use")]
pub async fn desktop_ui(args: serde_json::Value) -> anyhow::Result<String> {
    let args: DesktopUiArgs =
        serde_json::from_value(args).map_err(|e| anyhow::anyhow!("Bad desktop_ui args: {}", e))?;

    // mk talks to the desktop with blocking calls.
    tokio::task::spawn_blocking(move || run_desktop_ui(&args))
        .await
        .map_err(|e| anyhow::anyhow!("desktop_ui task panicked: {}", e))?
}

// ─── Stubs for when feature is not enabled ───────────────────────────────

#[cfg(not(feature = "computer-use"))]
pub async fn desktop_ui(_args: serde_json::Value) -> anyhow::Result<String> {
    Err(anyhow::anyhow!(
        "computer-use feature is not enabled. Rebuild blazer-core with --features computer-use"
    ))
}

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
