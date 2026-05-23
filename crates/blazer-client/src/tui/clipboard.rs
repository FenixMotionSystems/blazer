pub fn try_copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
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

/// Returns true if the clipboard currently contains image data (not text).
pub fn clipboard_has_image() -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("wl-paste")
            .arg("--list-types")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let types = String::from_utf8_lossy(&out.stdout);
                return types.lines().any(|t| t.trim().starts_with("image/"));
            }
        }
        if let Ok(out) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "TARGETS", "-o"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let types = String::from_utf8_lossy(&out.stdout);
                return types.lines().any(|t| t.trim().starts_with("image/"));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("osascript")
            .args(["-e", "clipboard info"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let info = String::from_utf8_lossy(&out.stdout).to_lowercase();
                if info.contains("png") || info.contains("jpeg") || info.contains("tiff") {
                    return true;
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "if ((Get-Clipboard -Format Image) -ne $null) { 'true' } else { 'false' }",
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                return String::from_utf8_lossy(&out.stdout).trim() == "true";
            }
        }
    }
    false
}

/// Try to read an image from the clipboard and save it to a temp file.
pub fn try_paste_image_from_clipboard() -> Option<String> {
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
        if let Ok(out) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Clipboard"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout)
                    .trim_end_matches('\n')
                    .to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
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
