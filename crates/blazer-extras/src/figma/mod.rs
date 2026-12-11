//! Native Figma Connector (`figma_inspect`, `figma_export`).
//!
//! Inspects Figma design files, frames, components, auto-layout properties,
//! hex color tokens, typography, and design comments (`figma_inspect`), and
//! exports rendered PNG/SVG frames (`figma_export`) directly into Blazer's
//! vision pipeline so the agent can both read the exact CSS/layout specs and
//! see the rendered frame.
//!
//! Authentication resolution order:
//! 1. `FIGMA_TOKEN`, `FIGMA_API_KEY`, or `BLAZER_FIGMA_TOKEN` environment variable.
//! 2. `~/.blazer/auth.json` (`BLAZER_AUTH_FILE` moves it): a `figma` or
//!    `figma_token` entry in the `connectors` namespace — what `/key figma`
//!    files — or in `shared`.

use crate::ToolResult;
use anyhow::{anyhow, Context, Result};
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_FIGMA_API_BASE: &str = "https://api.figma.com/v1";

fn figma_api_base() -> String {
    std::env::var("BLAZER_FIGMA_API_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_FIGMA_API_BASE.to_string())
}

pub fn resolve_figma_token() -> Option<String> {
    token_with_source().map(|(token, _)| token)
}

/// The token and the place it came from, in one lookup, so the card that says
/// what the connector found and the call that uses it keep the same order
/// (decision of 11-12, question 26.4). Never the token itself.
fn token_with_source() -> Option<(String, &'static str)> {
    for env_key in ["FIGMA_TOKEN", "FIGMA_API_KEY", "BLAZER_FIGMA_TOKEN"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some((trimmed.to_string(), env_key));
            }
        }
    }

    blazer_common::auth::resolve_connector_secret(&["figma", "figma_token"])
        .map(|token| (token, "~/.blazer/auth.json"))
}

/// What the connector found for its card: where the token came from, or every
/// place that was looked at. There is no public mode here — without a token
/// nothing can be read.
pub fn presence() -> blazer_common::connectors::ConnectorFound {
    use blazer_common::connectors::ConnectorFound;
    match token_with_source() {
        Some((_, source)) => ConnectorFound::Found(source.to_string()),
        None => ConnectorFound::Missing(
            "FIGMA_TOKEN, FIGMA_API_KEY, BLAZER_FIGMA_TOKEN, ~/.blazer/auth.json".to_string(),
        ),
    }
}

/// Normalize a Figma node ID (`"12-34"` or `"12%3A34"` -> `"12:34"`).
pub fn normalize_node_id(raw: &str) -> String {
    let decoded = raw.trim().replace("%3A", ":").replace("%3a", ":");
    if decoded.contains(':') {
        decoded
    } else {
        decoded.replace('-', ":")
    }
}

/// Extract `(file_key, optional_node_id)` from a Figma URL or a plain `file_key`.
pub fn parse_figma_target(url_or_key: &str) -> Option<(String, Option<String>)> {
    let trimmed = url_or_key.trim();
    if trimmed.is_empty() {
        return None;
    }

    if !trimmed.contains('/') && !trimmed.contains(':') {
        return Some((trimmed.to_string(), None));
    }

    let (path_part, query_part) = match trimmed.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (trimmed, None),
    };

    let mut file_key = None;
    let segments: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();
    for (idx, seg) in segments.iter().enumerate() {
        if matches!(*seg, "design" | "file" | "board" | "proto") {
            if let Some(next) = segments.get(idx + 1) {
                file_key = Some((*next).to_string());
                break;
            }
        }
    }

    let file_key = file_key?;
    let mut node_id = None;
    if let Some(q) = query_part {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "node-id" && !v.trim().is_empty() {
                    node_id = Some(normalize_node_id(v));
                }
            }
        }
    }

    Some((file_key, node_id))
}

fn resolve_target(args: &Value) -> Result<(String, Vec<String>)> {
    let raw_target = args
        .get("url")
        .or_else(|| args.get("file_key"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Figma tool requires `url` (Figma link) or `file_key`"))?;

    let (file_key, url_node) = parse_figma_target(raw_target).ok_or_else(|| {
        anyhow!(
            "Could not extract `file_key` from `{raw_target}`. Pass a valid Figma URL or file_key."
        )
    })?;

    let mut node_ids = Vec::new();
    if let Some(arr) = args.get("node_ids").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                node_ids.push(normalize_node_id(s));
            }
        }
    }
    if let Some(single) = args
        .get("node_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        for part in single.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let norm = normalize_node_id(part);
            if !node_ids.contains(&norm) {
                node_ids.push(norm);
            }
        }
    }
    if node_ids.is_empty() {
        if let Some(n) = url_node {
            node_ids.push(n);
        }
    }

    Ok((file_key, node_ids))
}

fn build_figma_client(token: &str) -> Result<reqwest::Client> {
    let mut headers = HeaderMap::new();
    headers.insert(USER_AGENT, HeaderValue::from_static("Blazer-Agent/1.0"));
    headers.insert(
        "X-Figma-Token",
        HeaderValue::from_str(token).context("Invalid characters in Figma token")?,
    );
    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(30))
        .build()
        .context("Failed to build Figma HTTP client")
}

fn rgba_to_hex(color: &Value, opacity_override: Option<f64>) -> Option<String> {
    let r = (color.get("r")?.as_f64()? * 255.0).round() as u8;
    let g = (color.get("g")?.as_f64()? * 255.0).round() as u8;
    let b = (color.get("b")?.as_f64()? * 255.0).round() as u8;
    let a = opacity_override
        .or_else(|| color.get("a").and_then(|v| v.as_f64()))
        .unwrap_or(1.0);
    if (a - 1.0).abs() < 0.01 {
        Some(format!("#{r:02X}{g:02X}{b:02X}"))
    } else {
        Some(format!("rgba({r}, {g}, {b}, {a:.2})"))
    }
}

pub fn summarize_figma_node(node: &Value, indent: usize, max_depth: usize, out: &mut String) {
    if indent > max_depth {
        return;
    }
    let pad = "  ".repeat(indent);
    let id = node["id"].as_str().unwrap_or("");
    let name = node["name"].as_str().unwrap_or("unnamed");
    let kind = node["type"].as_str().unwrap_or("NODE");

    let mut meta = Vec::new();
    if let Some(bbox) = node.get("absoluteBoundingBox") {
        let w = bbox["width"].as_f64().unwrap_or(0.0).round() as i64;
        let h = bbox["height"].as_f64().unwrap_or(0.0).round() as i64;
        if w > 0 || h > 0 {
            meta.push(format!("{w}×{h}px"));
        }
    }
    if let Some(layout) = node["layoutMode"].as_str().filter(|m| *m != "NONE") {
        let gap = node["itemSpacing"].as_f64().unwrap_or(0.0).round() as i64;
        let pt = node["paddingTop"].as_f64().unwrap_or(0.0).round() as i64;
        let pr = node["paddingRight"].as_f64().unwrap_or(0.0).round() as i64;
        let pb = node["paddingBottom"].as_f64().unwrap_or(0.0).round() as i64;
        let pl = node["paddingLeft"].as_f64().unwrap_or(0.0).round() as i64;
        meta.push(format!(
            "layout={layout} gap={gap}px pad={pt}/{pr}/{pb}/{pl}"
        ));
    }
    if let Some(radius) = node["cornerRadius"].as_f64().filter(|r| *r > 0.0) {
        meta.push(format!("radius={}px", radius.round() as i64));
    }
    if let Some(fills) = node["fills"].as_array() {
        let mut colors = Vec::new();
        for fill in fills {
            if fill["visible"].as_bool() == Some(false) {
                continue;
            }
            if fill["type"].as_str() == Some("SOLID") {
                if let Some(c) = fill.get("color") {
                    let op = fill.get("opacity").and_then(|v| v.as_f64());
                    if let Some(hex) = rgba_to_hex(c, op) {
                        colors.push(hex);
                    }
                }
            }
        }
        if !colors.is_empty() {
            meta.push(format!("fill={}", colors.join(",")));
        }
    }
    if kind == "TEXT" {
        if let Some(style) = node.get("style") {
            let fam = style["fontFamily"].as_str().unwrap_or("");
            let weight = style["fontWeight"].as_u64().unwrap_or(400);
            let size = style["fontSize"].as_f64().unwrap_or(0.0).round() as i64;
            if !fam.is_empty() && size > 0 {
                meta.push(format!("font=\"{fam}\" {weight} {size}px"));
            }
        }
    }

    let meta_str = if meta.is_empty() {
        String::new()
    } else {
        format!(" ({})", meta.join(", "))
    };
    out.push_str(&format!("{pad}- [{kind}] **{name}** `{id}`{meta_str}\n"));

    if kind == "TEXT" {
        if let Some(chars) = node["characters"].as_str().filter(|s| !s.trim().is_empty()) {
            let snippet: String = chars.replace('\n', " ").chars().take(140).collect();
            out.push_str(&format!("{pad}  text: \"{snippet}\"\n"));
        }
    }

    if indent < max_depth {
        if let Some(children) = node["children"].as_array() {
            for child in children.iter().take(60) {
                summarize_figma_node(child, indent + 1, max_depth, out);
            }
            if children.len() > 60 {
                out.push_str(&format!(
                    "{pad}  ... ({} more child nodes omitted)\n",
                    children.len() - 60
                ));
            }
        }
    }
}

pub async fn figma_inspect(args: &Value) -> Result<ToolResult> {
    let base = figma_api_base();
    let token = resolve_figma_token().ok_or_else(|| {
        anyhow!(
            "Figma connector requires a personal access token. Set `FIGMA_TOKEN` in the environment or file one with `/key figma` (the `connectors` namespace of `~/.blazer/auth.json`)."
        )
    })?;
    figma_inspect_with(args, &base, &token).await
}

pub async fn figma_inspect_with(args: &Value, base_url: &str, token: &str) -> Result<ToolResult> {
    let (file_key, node_ids) = resolve_target(args)?;
    let depth = args
        .get("depth")
        .and_then(|v| v.as_u64())
        .unwrap_or(if node_ids.is_empty() { 2 } else { 4 })
        .clamp(1, 8) as usize;
    let default_action = if node_ids.is_empty() { "file" } else { "nodes" };
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or(default_action)
        .trim()
        .to_lowercase();

    let client = build_figma_client(token)?;

    match action.as_str() {
        "comments" => {
            let url = format!("{base_url}/files/{file_key}/comments");
            let resp = client.get(&url).send().await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(anyhow!(
                    "Figma comments API failed (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let comments = data["comments"].as_array().cloned().unwrap_or_default();
            if comments.is_empty() {
                return Ok(ToolResult::ok(format!(
                    "No comments found on Figma file `{file_key}`."
                )));
            }
            let mut out = format!(
                "Comments on Figma file `{file_key}` ({}):\n",
                comments.len()
            );
            for c in comments.iter().take(40) {
                let user = c["user"]["handle"].as_str().unwrap_or("unknown");
                let created = c["created_at"].as_str().unwrap_or("");
                let msg = c["message"].as_str().unwrap_or("");
                let node_id = c["client_meta"]["node_id"].as_str().unwrap_or("");
                let node_tag = if node_id.is_empty() {
                    String::new()
                } else {
                    format!(" [node `{node_id}`]")
                };
                out.push_str(&format!("\n- **@{user}** ({created}){node_tag}: {msg}"));
            }
            Ok(ToolResult::ok(out))
        }
        "nodes" if !node_ids.is_empty() => {
            let ids_param = urlencoding::encode(&node_ids.join(",")).into_owned();
            let url = format!("{base_url}/files/{file_key}/nodes?ids={ids_param}&depth={depth}");
            let resp = client.get(&url).send().await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(anyhow!(
                    "Figma nodes API failed (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let file_name = data["name"].as_str().unwrap_or(&file_key);
            let mut out = format!(
                "# Figma File: {file_name} (`{file_key}`)\nInspected nodes: {}\n\n",
                node_ids.join(", ")
            );
            if let Some(nodes_obj) = data["nodes"].as_object() {
                for (nid, entry) in nodes_obj {
                    if let Some(doc) = entry.get("document") {
                        summarize_figma_node(doc, 0, depth, &mut out);
                    } else {
                        out.push_str(&format!("- Node `{nid}`: (not found)\n"));
                    }
                }
            }
            Ok(ToolResult::ok(out))
        }
        "file" | "nodes" => {
            let url = format!("{base_url}/files/{file_key}?depth={depth}");
            let resp = client.get(&url).send().await?;
            let status = resp.status();
            let data: Value = resp.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(anyhow!(
                    "Figma file API failed (HTTP {}): {}",
                    status.as_u16(),
                    data
                ));
            }
            let file_name = data["name"].as_str().unwrap_or(&file_key);
            let last_modified = data["lastModified"].as_str().unwrap_or("");
            let mut out = format!(
                "# Figma File: {file_name} (`{file_key}`)\nLast modified: {last_modified}\n\n"
            );
            if let Some(doc) = data.get("document") {
                summarize_figma_node(doc, 0, depth, &mut out);
            }
            Ok(ToolResult::ok(out))
        }
        other => Err(anyhow!(
            "Unknown figma_inspect action `{other}`. Valid actions: file, nodes, comments."
        )),
    }
}

pub async fn figma_export(args: &Value, output_dir: Option<&Path>) -> Result<ToolResult> {
    let base = figma_api_base();
    let token = resolve_figma_token().ok_or_else(|| {
        anyhow!(
            "Figma connector requires a personal access token. Set `FIGMA_TOKEN` in the environment or file one with `/key figma` (the `connectors` namespace of `~/.blazer/auth.json`)."
        )
    })?;
    figma_export_with(args, output_dir, &base, &token).await
}

pub async fn figma_export_with(
    args: &Value,
    output_dir: Option<&Path>,
    base_url: &str,
    token: &str,
) -> Result<ToolResult> {
    let (file_key, node_ids) = resolve_target(args)?;
    if node_ids.is_empty() {
        return Err(anyhow!(
            "figma_export requires at least one `node_id` (or `node_ids`, or `?node-id=...` in the Figma URL). Use `figma_inspect` first to find frame/component node IDs."
        ));
    }
    if node_ids.len() > 6 {
        return Err(anyhow!(
            "figma_export supports up to 6 node IDs per call (got {}).",
            node_ids.len()
        ));
    }

    let format = args
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("png")
        .trim()
        .to_lowercase();
    if !matches!(format.as_str(), "png" | "svg" | "jpg") {
        return Err(anyhow!(
            "Unsupported figma_export `format` `{format}` (expected `png`, `svg`, or `jpg`)."
        ));
    }
    let scale = args
        .get("scale")
        .and_then(|v| v.as_f64())
        .unwrap_or(2.0)
        .clamp(0.5, 4.0);

    let dest_dir: PathBuf = match output_dir {
        Some(d) => d.to_path_buf(),
        None => std::env::temp_dir().join("blazer_figma_exports"),
    };
    std::fs::create_dir_all(&dest_dir).with_context(|| {
        format!(
            "Failed to create Figma export directory {}",
            dest_dir.display()
        )
    })?;

    let client = build_figma_client(token)?;
    let ids_param = urlencoding::encode(&node_ids.join(",")).into_owned();
    let images_url =
        format!("{base_url}/images/{file_key}?ids={ids_param}&format={format}&scale={scale}");
    let resp = client.get(&images_url).send().await?;
    let status = resp.status();
    let data: Value = resp.json().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "Figma images API failed (HTTP {}): {}",
            status.as_u16(),
            data
        ));
    }

    let images_map = data["images"]
        .as_object()
        .ok_or_else(|| anyhow!("Figma images response missing `images` map"))?;

    let mut out =
        format!("Exported Figma frame(s) from `{file_key}` (format={format}, scale={scale}):\n");
    for nid in &node_ids {
        let Some(render_url) = images_map.get(nid).and_then(|v| v.as_str()) else {
            out.push_str(&format!(
                "\n- Node `{nid}`: render URL not returned by Figma\n"
            ));
            continue;
        };
        let bytes = client
            .get(render_url)
            .send()
            .await
            .with_context(|| format!("Failed to download rendered Figma image for `{nid}`"))?
            .bytes()
            .await?;
        let safe_key: String = file_key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let safe_nid: String = nid
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let filename = format!("figma_{safe_key}_{safe_nid}.{format}");
        let file_path = dest_dir.join(&filename);
        std::fs::write(&file_path, &bytes)
            .with_context(|| format!("Failed to save Figma export to {}", file_path.display()))?;
        out.push_str(&format!(
            "\nFrame `{nid}` ({} bytes):\npath: {}\n",
            bytes.len(),
            file_path.display()
        ));
    }

    Ok(ToolResult::ok(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_figma_design_and_file_urls_and_normalizes_node_ids() {
        let (key, node) = parse_figma_target(
            "https://www.figma.com/design/AbCdEf12345/Blazer-Design-System?node-id=42-108&t=xyz",
        )
        .unwrap();
        assert_eq!(key, "AbCdEf12345");
        assert_eq!(node.as_deref(), Some("42:108"));

        let (key2, node2) = parse_figma_target("AbCdEf12345").unwrap();
        assert_eq!(key2, "AbCdEf12345");
        assert_eq!(node2, None);
    }

    #[test]
    fn summarizes_figma_node_with_layout_colors_and_typography() {
        let sample = json!({
            "id": "42:108",
            "name": "Hero Card",
            "type": "FRAME",
            "absoluteBoundingBox": { "width": 360.0, "height": 180.0 },
            "layoutMode": "VERTICAL",
            "itemSpacing": 12.0,
            "paddingTop": 16.0,
            "paddingRight": 20.0,
            "paddingBottom": 16.0,
            "paddingLeft": 20.0,
            "cornerRadius": 8.0,
            "fills": [
                { "type": "SOLID", "color": { "r": 0.1, "g": 0.2, "b": 0.4, "a": 1.0 } }
            ],
            "children": [
                {
                    "id": "42:109",
                    "name": "Title",
                    "type": "TEXT",
                    "characters": "Conectores Nativos",
                    "style": { "fontFamily": "Inter", "fontWeight": 600, "fontSize": 18.0 }
                }
            ]
        });

        let mut summary = String::new();
        summarize_figma_node(&sample, 0, 3, &mut summary);
        assert!(summary.contains("Hero Card"));
        assert!(summary.contains("360×180px"));
        assert!(summary.contains("layout=VERTICAL gap=12px pad=16/20/16/20"));
        assert!(summary.contains("radius=8px"));
        assert!(summary.contains("#1A3366"));
        assert!(summary.contains("Conectores Nativos"));
        assert!(summary.contains("font=\"Inter\" 600 18px"));
    }

    #[tokio::test]
    async fn figma_inspect_and_export_roundtrip_over_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");

                if first_line.starts_with("GET /v1/files/AbCdEf12345/nodes") {
                    let body = r#"{"name":"Blazer UI","nodes":{"42:108":{"document":{"id":"42:108","name":"Connectors Tab","type":"FRAME","absoluteBoundingBox":{"width":640.0,"height":480.0}}}}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("GET /v1/images/AbCdEf12345") {
                    let body =
                        format!(r#"{{"images":{{"42:108":"http://{addr}/rendered/42_108.png"}}}}"#);
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("GET /rendered/42_108.png") {
                    let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\nfake_png_payload";
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(png_bytes).await;
                }
            }
        });

        let base_url = format!("http://{addr}/v1");

        // 1. figma_inspect on URL with ?node-id=42-108
        let inspect_res = figma_inspect_with(
            &json!({
                "url": "https://www.figma.com/design/AbCdEf12345/Blazer-UI?node-id=42-108"
            }),
            &base_url,
            "figd_test",
        )
        .await
        .unwrap();
        assert!(inspect_res.output.contains("Connectors Tab"));
        assert!(inspect_res.output.contains("640×480px"));

        // 2. figma_export downloads the PNG into output_dir and emits `path: ...`
        let out_dir = tempfile::tempdir().unwrap();
        let export_res = figma_export_with(
            &json!({
                "url": "https://www.figma.com/design/AbCdEf12345/Blazer-UI?node-id=42-108",
                "format": "png"
            }),
            Some(out_dir.path()),
            &base_url,
            "figd_test",
        )
        .await
        .unwrap();
        assert!(export_res.output.contains("path: "));
        assert!(out_dir.path().join("figma_AbCdEf12345_42_108.png").exists());

        server.abort();
    }
}

/// What this connector teaches the model when it is on.
pub const GUIDE: &str = include_str!("guide.md");
