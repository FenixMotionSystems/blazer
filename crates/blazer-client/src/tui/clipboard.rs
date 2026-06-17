/// Returns `true` if the system clipboard currently holds image data.
pub fn clipboard_has_image() -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            return cb.get_image().is_ok();
        }
        return false;
    }

    #[cfg(target_os = "linux")]
    {
        for (program, args) in &[
            ("wl-paste", vec!["--type", "image/png"]),
            (
                "xclip",
                vec!["-selection", "clipboard", "-t", "image/png", "-o"],
            ),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    return true;
                }
            }
        }
        return false;
    }

    #[cfg(target_os = "macos")]
    {
        return std::process::Command::new("pngpaste")
            .arg("-")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
    }
}

pub fn try_copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            return clipboard.set_text(text).is_ok();
        }
        return false;
    }

    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
// Removed from this history: it came from another project and was rewritten later.
            if let Some((program, args)) = parts.split_first() {
                if let Ok(mut child) = std::process::Command::new(program)
                    .args(args)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(stdin) = child.stdin.as_mut() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    if child.wait().map(|status| status.success()).unwrap_or(false) {
                        return true;
                    }
                }
            }
        }
    }

    false
}

/// Try to read an image from the clipboard and save it to a temp file.
pub fn try_paste_image_from_clipboard() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        // Use Win32 API via arboard — avoids PowerShell subprocess that corrupts raw-mode terminal
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            if let Ok(img_data) = clipboard.get_image() {
                let temp = std::env::var("TEMP").unwrap_or_else(|_| "C:\\Temp".to_string());
                let dest = format!("{}\\blazer-paste-{}.png", temp, uuid::Uuid::new_v4());
                let img = image::RgbaImage::from_raw(
                    img_data.width as u32,
                    img_data.height as u32,
                    img_data.bytes.into_owned(),
                )?;
                img.save(&dest).ok()?;
                return Some(dest);
            }
        }
        return None;
    }

    #[cfg(target_os = "linux")]
    {
        for (program, args, ext) in &[
            ("wl-paste", vec!["--type", "image/png"], "png"),
            (
                "xclip",
                vec!["-selection", "clipboard", "-t", "image/png", "-o"],
                "png",
            ),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    let path = format!("/tmp/blazer-paste-{}.{}", uuid::Uuid::new_v4(), ext);
                    if std::fs::write(&path, &out.stdout).is_ok() {
                        return Some(path);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let path = format!("/tmp/blazer-paste-{}.png", uuid::Uuid::new_v4());
        if std::process::Command::new("pngpaste")
            .arg(&path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Some(path);
        }
    }

    None
}

pub fn try_paste_from_clipboard() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        // Use Win32 API via arboard — avoids PowerShell subprocess (~300ms startup penalty)
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            if let Ok(text) = clipboard.get_text() {
                let trimmed = text.trim_end_matches(['\r', '\n']).to_string();
                if !trimmed.is_empty() {
                    return Some(trimmed);
                }
            }
        }
        return None;
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("pbpaste")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                return Some(String::from_utf8_lossy(&out.stdout).into_owned());
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for (program, args) in &[
            ("wl-paste", vec!["--no-newline"]),
            ("xclip", vec!["-selection", "clipboard", "-o"]),
            ("xsel", vec!["--clipboard", "--output"]),
        ] {
            if let Ok(out) = std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .output()
            {
                if out.status.success() {
                    if let Ok(text) = String::from_utf8(out.stdout) {
                        return Some(text);
                    }
                    return None;
                }
            }
        }
    }

    None
}
