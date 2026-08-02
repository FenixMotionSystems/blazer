use serde_json::Value;
use std::net::IpAddr;

const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const HONEST_UA: &str = "Blazer/0.1";

/// Returns `true` for IPs that must be blocked in SSRF-protected mode:
/// loopback, private (RFC 1918 + ULA), link-local, and unspecified.
fn is_blocked_host_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()           // 127.0.0.0/8
                || v4.is_private()     // 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16
                || v4.is_link_local()  // 169.254.0.0/16
                || v4.is_unspecified() // 0.0.0.0
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()           // ::1
                || v6.is_unicast_link_local()  // fe80::/10
                || v6.is_unspecified() // ::
                || v6.is_unique_local() // fc00::/7 (ULA)
        }
    }
}

fn outbound_url(args: &Value) -> anyhow::Result<reqwest::Url> {
    let url = args
        .get("url")
        .or_else(|| args.get("query_url"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing 'url' argument"))?;

    let parsed = reqwest::Url::parse(url)
        .map_err(|error| anyhow::anyhow!("Invalid URL '{}': {}", url, error))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(anyhow::anyhow!(
            "Unsupported URL scheme '{}'. Use http:// or https://",
            scheme
        ));
    }
    Ok(parsed)
}

/// Check whether a URL targets a blocked host (SSRF guard).
/// Only active when `BLAZER_BLOCK_PRIVATE_FETCH=1`.
fn check_ssrf(url: &reqwest::Url) -> anyhow::Result<()> {
    if std::env::var("BLAZER_BLOCK_PRIVATE_FETCH")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        let host = url
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("URL has no host"))?;
        // Fast-path: reject obvious loopback hostnames
        if host == "localhost" || host == "0.0.0.0" || host == "[::1]" || host == "::1" {
            return Err(anyhow::anyhow!(
                "SSRF blocked: '{}' resolves to a private/loopback address",
                host
            ));
        }
        use std::net::ToSocketAddrs;
        let addrs = format!("{}:0", host)
            .to_socket_addrs()
            .map_err(|e| anyhow::anyhow!("DNS resolution failed for '{}': {}", host, e))?;
        for addr in addrs {
            if is_blocked_host_ip(addr.ip()) {
                return Err(anyhow::anyhow!(
                    "SSRF blocked: '{}' resolves to {} which is a private/loopback/link-local address",
                    host,
                    addr.ip()
                ));
            }
        }
    }
    Ok(())
}

// Removed from this history: it came from another project and was rewritten later.

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let start = lower.find("<title>")?;
    let end_rel = lower[start + 7..].find("</title>")?;
    let content_start = start + 7;
    let content_end = content_start + end_rel;
    // These byte offsets are into `lower`. to_lowercase() can change a string's byte
    // length (e.g. 'İ' U+0130 → "i̇"), so with such a char before/in the title they
    // may not align to `html` — a raw slice could land mid-char and panic on a real
    // web page. Prefer the original-case slice when it lines up; fall back to the
    // boundary-safe lowercased slice otherwise.
    let content = html
        .get(content_start..content_end)
        .unwrap_or(&lower[content_start..content_end]);
    Some(content.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// Cap fetched page content at `max_chars`, cutting where it means something.
///
/// This is prose on its way into the model's context, so a raw
/// `chars().take(n)` ending mid-word reads as a broken fetch rather than a
/// shortened one. The budget stays in characters — the byte offset of the
/// character cap is what the boundary search is given.
pub(crate) fn truncate_chars(value: String, max_chars: usize) -> String {
    if max_chars == 0 || value.chars().count() <= max_chars {
        return value;
    }
    let cap_bytes = value
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    format!(
        "{}…",
        blazer_common::text::truncate_on_boundary(&value, cap_bytes).trim_end()
    )
}

fn fetch_accept_header(format: &str) -> &'static str {
    match format {
        "markdown" => {
            "text/markdown;q=1.0, text/x-markdown;q=0.9, text/plain;q=0.8, text/html;q=0.7, */*;q=0.1"
        }
        "text" => "text/plain;q=1.0, text/markdown;q=0.9, text/html;q=0.8, */*;q=0.1",
        "html" => "text/html;q=1.0, application/xhtml+xml;q=0.9, text/plain;q=0.8, text/markdown;q=0.7, */*;q=0.1",
        _ => "text/html,application/xhtml+xml,text/markdown,text/plain,application/json;q=0.9,*/*;q=0.5",
    }
}

async fn send_fetch_request(
    client: &reqwest::Client,
    url: &reqwest::Url,
    format: &str,
    user_agent: &str,
) -> anyhow::Result<reqwest::Response> {
    Ok(client
        .get(url.clone())
        .header(reqwest::header::USER_AGENT, user_agent)
        .header(reqwest::header::ACCEPT, fetch_accept_header(format))
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .send()
        .await?)
}

// =============================================================================
// Exa REST API helpers
// =============================================================================

#[derive(serde::Deserialize, Debug)]
struct ExaSearchResponse {
    results: Vec<ExaSearchResult>,
}

#[derive(serde::Deserialize, Debug)]
struct ExaSearchResult {
    title: Option<String>,
    url: String,
    published_date: Option<String>,
    highlights: Option<Vec<String>>,
}

async fn search_exa_rest(query: &str, max_results: usize, api_key: &str) -> anyhow::Result<String> {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "query": query,
        "type": "auto",
        "num_results": max_results,
        "contents": {
            "highlights": true
        }
    });

    let response = client
        .post("https://api.exa.ai/search")
        .header("x-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "Exa search returned HTTP {}: {}",
            status.as_u16(),
            body
        ));
    }

    let json: ExaSearchResponse = response.json().await?;
    let mut output = format!("# WebSearch\n- Provider: exa\n- Query: {}\n\n", query);

    for (index, result) in json.results.iter().enumerate() {
        let title = result.title.as_deref().unwrap_or("(No title)").trim();
        if title.is_empty() || title == "(No title)" {
            let title_from_url = result
                .url
                .split("://")
                .nth(1)
                .unwrap_or(&result.url)
                .split('/')
                .next()
                .unwrap_or("(No title)");
            output.push_str(&format!(
                "{}. {}\n   URL: {}\n",
                index + 1,
                title_from_url,
                result.url
            ));
        } else {
            output.push_str(&format!(
                "{}. {}\n   URL: {}\n",
                index + 1,
                title,
                result.url
            ));
        }

        if let Some(published_date) = result.published_date.as_deref() {
            let trimmed = published_date.trim();
            if !trimmed.is_empty() {
                output.push_str(&format!("   Published: {}\n", trimmed));
            }
        }

        if let Some(highlights) = &result.highlights {
            for highlight in highlights.iter().take(2) {
                let trimmed = highlight.trim();
                if !trimmed.is_empty() {
                    output.push_str(&format!("   {}\n", trimmed));
                }
            }
        }
        output.push('\n');
    }

    if json.results.is_empty() {
        output.push_str("No search results found.");
    }

    Ok(output)
}

#[derive(serde::Deserialize, Debug)]
struct ExaContentsResponse {
    results: Vec<ExaContentResult>,
}

#[derive(serde::Deserialize, Debug)]
struct ExaContentResult {
    url: String,
    title: Option<String>,
    text: Option<String>,
}

async fn fetch_exa_contents(url: &str, api_key: &str) -> anyhow::Result<String> {
    let client = reqwest::Client::new();
    let body = serde_json::json!({
        "urls": [url],
        "text": { "maxCharacters": 10000 }
    });

    let response = client
        .post("https://api.exa.ai/contents")
        .header("x-api-key", api_key)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "Exa contents returned HTTP {}: {}",
            status.as_u16(),
            body
        ));
    }

    let json: ExaContentsResponse = response.json().await?;

    for result in &json.results {
        if let Some(text) = &result.text {
            let title = result
                .title
                .as_deref()
                .unwrap_or(result.url.as_str())
                .trim();
            let mut output = String::new();
            output.push_str("# WebFetch\n");
            output.push_str(&format!("- URL: {}\n", result.url));
            if !title.is_empty() && title != result.url {
                output.push_str(&format!("- Title: {}\n", title));
            }
            output.push_str("\n");
            output.push_str(text.trim());
            return Ok(output);
        }
    }

    Err(anyhow::anyhow!(
        "Exa contents returned no text for the requested URL"
    ))
}

// =============================================================================
// Public API
// =============================================================================

pub async fn web_fetch(args: &Value, exa_key: Option<&str>) -> anyhow::Result<String> {
    let url = outbound_url(args)?;
    check_ssrf(&url)?;
    let max_chars = args
        .get("max_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .unwrap_or(10_000)
        .clamp(512, 100_000);

    // If Exa key available, use Exa contents API for clean extraction
    if let Some(key) = exa_key {
        match fetch_exa_contents(&url.to_string(), key).await {
            Ok(text) => {
                return Ok(truncate_chars(text, max_chars));
            }
            Err(e) => {
                // Fall through to direct fetch if Exa fails
                tracing::warn!(
                    "Exa contents fetch failed, falling back to direct fetch: {}",
                    e
                );
            }
        }
    }

    // Direct fetch fallback (existing logic)
    let format = args
        .get("format")
        .and_then(|value| value.as_str())
        .unwrap_or("markdown");
    let timeout_ms = args
        .get("timeout_ms")
        .or_else(|| args.get("timeout"))
        .and_then(|value| value.as_u64())
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(1_000, MAX_TIMEOUT_MS);

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(timeout_ms))
        .build()?;

    let initial = send_fetch_request(&client, &url, format, BROWSER_UA).await?;
    let response = if initial.status() == reqwest::StatusCode::FORBIDDEN
        && initial
            .headers()
            .get("cf-mitigated")
            .and_then(|value| value.to_str().ok())
            == Some("challenge")
    {
        send_fetch_request(&client, &url, format, HONEST_UA).await?
    } else {
        initial
    };

    let status = response.status();
    if !status.is_success() {
        return Err(anyhow::anyhow!(
            "web_fetch failed with HTTP {} for {}",
            status.as_u16(),
            url
        ));
    }

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();

    if let Some(content_length) = response
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
    {
        if content_length > MAX_RESPONSE_BYTES {
            return Err(anyhow::anyhow!(
                "web_fetch response too large ({} bytes, limit {} bytes)",
                content_length,
                MAX_RESPONSE_BYTES
            ));
        }
    }

    // Stream the body with a hard cap so a server that omits/lies about
    // Content-Length (or uses chunked encoding) can't force us to buffer an
    // arbitrarily large response into memory before the size check — that would
    // be an OOM DoS, and web_fetch also runs server-side. Caps RAM at
    // MAX_RESPONSE_BYTES + one chunk.
    use futures::StreamExt;
    let mut stream = response.bytes_stream();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(anyhow::anyhow!(
                "web_fetch response too large (limit {} bytes)",
                MAX_RESPONSE_BYTES
            ));
        }
        bytes.extend_from_slice(&chunk);
    }

    let text = String::from_utf8_lossy(&bytes).to_string();
    let title = extract_title(&text);

    let rendered = if content_type.contains("text/html") {
        match format {
            "html" => text.clone(),
            "text" | "markdown" => strip_html(&text),
            other => {
                return Err(anyhow::anyhow!(
                    "Unsupported format '{}'. Use text, markdown, or html.",
                    other
                ))
            }
        }
    } else {
        text.clone()
    };

    let rendered = truncate_chars(rendered, max_chars);
    let mut output = String::new();
    output.push_str("# WebFetch\n");
    output.push_str(&format!("- URL: {}\n", url));
    output.push_str(&format!("- Content-Type: {}\n", content_type));
    if let Some(title) = title.filter(|value| !value.trim().is_empty()) {
        output.push_str(&format!("- Title: {}\n", title.trim()));
    }
    output.push_str("\n");
    output.push_str(&rendered);
    Ok(output)
}

pub async fn web_search(args: &Value, exa_key: Option<&str>) -> anyhow::Result<String> {
    let query = args
        .get("query")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Missing 'query' argument"))?;

    let max_results = args
        .get("max_results")
        .or_else(|| args.get("limit"))
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .unwrap_or(5)
        .clamp(1, 10);

    if exa_key.is_none() {
        return Err(anyhow::anyhow!(
            "WebSearch requires exa_api_key — add it to [tools] in config"
        ));
    }

    search_exa_rest(query, max_results, exa_key.unwrap()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bug: extract_title located <title>…</title> on `html.to_lowercase()` but sliced
    // the ORIGINAL `html` with those byte offsets. to_lowercase() can change byte
    // length ('İ' U+0130 → "i̇"), so a length-changing char before/in the title made
    // the raw slice land mid-char and panic on real web pages.
    #[test]
    fn extract_title_no_panic_when_lowercase_changes_byte_length() {
        let html = "İ<title>áéíóú</title>";
        let got = extract_title(html);
        assert!(got.is_some(), "should extract without panicking: {got:?}");
        assert!(got.unwrap().contains('á'));
    }

    #[test]
    fn extract_title_common_case_preserves_original_case() {
        let html = "<html><head><title>Hola Mundo</title></head></html>";
        assert_eq!(extract_title(html).as_deref(), Some("Hola Mundo"));
    }

    #[test]
    fn blocked_ip_loopback_v4() {
        assert!(is_blocked_host_ip("127.0.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("127.0.0.2".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_private_v4() {
        assert!(is_blocked_host_ip("10.0.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("172.16.0.1".parse().unwrap()));
        assert!(is_blocked_host_ip("192.168.1.1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_link_local_v4() {
        assert!(is_blocked_host_ip("169.254.169.254".parse().unwrap()));
        assert!(is_blocked_host_ip("169.254.0.1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_unspecified_v4() {
        assert!(is_blocked_host_ip("0.0.0.0".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_loopback_v6() {
        assert!(is_blocked_host_ip("::1".parse().unwrap()));
    }

    #[test]
    fn blocked_ip_ula_v6() {
        assert!(is_blocked_host_ip("fd00::1".parse().unwrap()));
    }

    #[test]
    fn allowed_ip_public() {
        assert!(!is_blocked_host_ip("8.8.8.8".parse().unwrap()));
        assert!(!is_blocked_host_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_blocked_host_ip("93.184.216.34".parse().unwrap()));
    }

    #[test]
    fn allowed_ip_public_v6() {
        assert!(!is_blocked_host_ip("2606:4700:4700::1111".parse().unwrap()));
    }

    #[test]
    fn truncate_chars_leaves_short_values_untouched() {
        assert_eq!(truncate_chars("hello".to_string(), 10), "hello");
    }

    #[test]
    fn truncate_chars_caps_long_values_with_ellipsis() {
        let result = truncate_chars("abcdefghij".to_string(), 4);
        assert_eq!(result, "abcd…");
    }

    #[test]
    fn truncate_chars_zero_means_unlimited() {
        assert_eq!(truncate_chars("abcdefghij".to_string(), 0), "abcdefghij");
    }
}
