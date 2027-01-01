//! The text a tool result becomes for the model.

use crate::protocol::{CallToolResult, McpContent, ResourceContents};

/// Characters of a base64 image shown when it could not be saved to a file.
const PREVIEW_CHARS: usize = 32;

/// Joins the readable form of every content item with newlines.
pub fn mcp_result_to_string(result: &CallToolResult) -> String {
    let rendered: Vec<String> = result.content.iter().map(render_content).collect();
    rendered.join("\n")
}

fn render_content(content: &McpContent) -> String {
    match content {
        McpContent::Text { text } => text.clone(),
        McpContent::Image { data, mime_type } => {
            if let Some(path) = save_mcp_image(data, mime_type) {
                return format!("[Image: {}]\npath: {}", mime_type, path.display());
            }
            let preview: String = data.chars().take(PREVIEW_CHARS).collect();
            let cut = data.chars().count() > PREVIEW_CHARS;
            format!(
                "[Image: {} | base64 preview: {}{}]",
                mime_type,
                preview,
                if cut { "…" } else { "" }
            )
        }
        McpContent::Resource { resource } => render_resource(resource),
        McpContent::Audio { mime_type, .. } => format!("[Audio: {}]", mime_type),
        McpContent::ResourceLink {
            uri,
            name,
            mime_type,
        } => render_resource_link(uri, name.as_deref(), mime_type.as_deref()),
        McpContent::Unknown => "[Content of a type Blazer cannot show]".to_owned(),
    }
}

fn render_resource(resource: &ResourceContents) -> String {
    let mut lines = vec![format!("[Resource: {}]", resource.uri)];
    if let Some(text) = &resource.text {
        lines.push(text.clone());
    } else if resource.blob.is_some() {
        let mime = resource.mime_type.as_deref().unwrap_or("application/octet-stream");
        lines.push(format!("[Binary resource: {}]", mime));
    }
    lines.join("\n")
}

fn render_resource_link(uri: &str, name: Option<&str>, mime_type: Option<&str>) -> String {
    let mut line = format!("[Resource link: {}", uri);
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        line.push_str(" | ");
        line.push_str(name);
    }
    if let Some(mime) = mime_type {
        line.push_str(" | ");
        line.push_str(mime);
    }
    line.push(']');
    line
}

/// Saves an image returned by a tool under `~/.blazer/tmp/mcp-images/` so the
/// agent can hand the model a path instead of base64 text.
fn save_mcp_image(data: &str, mime_type: &str) -> Option<std::path::PathBuf> {
    use base64::Engine;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
    let extension = match mime_type {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .ok()?;
    let directory = blazer_common::machine_guard::scratch_dir("tmp").join("mcp-images");
    std::fs::create_dir_all(&directory).ok()?;
    discard_old_images(&directory);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let serial = NEXT_FILE.fetch_add(1, Ordering::Relaxed);
    let path = directory.join(format!("{millis}-{}-{serial}.{extension}", std::process::id()));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

/// A saved image is handed over once; anything older than a day is noise.
fn discard_old_images(directory: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let limit = std::time::Duration::from_secs(24 * 60 * 60);
    for entry in entries.flatten() {
        let expired = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|written| written.elapsed().ok())
            .is_some_and(|age| age > limit);
        if expired {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{CallToolResult, McpContent, ResourceContents};

    fn text_item(value: &str) -> McpContent {
        McpContent::Text { text: value.to_owned() }
    }

    fn resource_item(
        uri: &str,
        mime_type: Option<&str>,
        text: Option<&str>,
        blob: Option<&str>,
    ) -> McpContent {
        McpContent::Resource {
            resource: ResourceContents {
                uri: uri.to_owned(),
                mime_type: mime_type.map(str::to_owned),
                text: text.map(str::to_owned),
                blob: blob.map(str::to_owned),
            },
        }
    }

    fn answer(content: Vec<McpContent>) -> CallToolResult {
        CallToolResult {
            content,
            is_error: false,
        }
    }

    #[test]
    fn text_content_is_returned_verbatim() {
        let result = answer(vec![text_item("hello")]);
        assert_eq!(mcp_result_to_string(&result), "hello");
    }

    #[test]
    fn an_image_result_is_saved_and_handed_over_by_path() {
        use base64::Engine;
        let png = [0x89u8, b'P', b'N', b'G', 1, 2, 3];
        let result = answer(vec![
            text_item("Rendered."),
            McpContent::Image {
                data: base64::engine::general_purpose::STANDARD.encode(png),
                mime_type: "image/png".to_string(),
            },
        ]);
        let text = mcp_result_to_string(&result);
        let path = text
            .lines()
            .find_map(|line| line.strip_prefix("path: "))
            .unwrap_or_else(|| panic!("no path line in {text}"));
        assert!(path.ends_with(".png"), "{path}");
        assert_eq!(std::fs::read(path).unwrap(), png);
        assert!(text.starts_with("Rendered."));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_resource_with_text_shows_its_uri_and_contents() {
        let result = answer(vec![resource_item(
            "file:///foo.txt",
            Some("text/plain"),
            Some("file contents"),
            None,
        )]);
        let text = mcp_result_to_string(&result);
        assert!(text.contains("[Resource: file:///foo.txt]"));
        assert!(text.contains("file contents"));
    }

    #[test]
    fn a_binary_resource_shows_its_mime_type() {
        let result = answer(vec![resource_item(
            "file:///img.png",
            Some("image/png"),
            None,
            Some("BASE64=="),
        )]);
        let text = mcp_result_to_string(&result);
        assert!(text.contains("[Resource: file:///img.png]"));
        assert!(text.contains("[Binary resource: image/png]"));
    }

    #[test]
    fn mixed_content_is_joined_with_newlines() {
        let result = answer(vec![text_item("line one"), text_item("line two")]);
        assert_eq!(mcp_result_to_string(&result), "line one\nline two");
    }

    #[test]
    fn newer_content_types_are_read_without_failing() {
        let raw = serde_json::json!({
            "content": [
                { "type": "text", "text": "hecho" },
                { "type": "audio", "data": "UklGRg==", "mimeType": "audio/wav" },
                {
                    "type": "resource_link",
                    "uri": "file:///informe.pdf",
                    "name": "informe.pdf",
                    "mimeType": "application/pdf"
                },
                { "type": "something_from_2030", "whatever": 1 }
            ],
            "structuredContent": { "ok": true }
        });
        let result: CallToolResult =
            serde_json::from_value(raw).expect("a modern tool result could not be read");
        let text = mcp_result_to_string(&result);
        assert!(text.contains("hecho"), "{text}");
        assert!(text.contains("[Audio: audio/wav]"), "{text}");
        assert!(text.contains("[Resource link: file:///informe.pdf"), "{text}");
    }

    #[test]
    fn a_non_ascii_image_preview_is_cut_whole_and_does_not_panic() {
        let result = answer(vec![McpContent::Image {
            data: "数据😀".repeat(20),
            mime_type: "image/unknown".into(),
        }]);
        let rendered = std::panic::catch_unwind(|| mcp_result_to_string(&result))
            .expect("cutting the preview must not panic on non-ASCII bytes");
        assert!(rendered.contains("[Image: image/unknown"), "{rendered}");
    }
}
