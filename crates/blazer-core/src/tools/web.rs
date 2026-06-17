use serde_json::Value;

const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const HONEST_UA: &str = "Blazer/0.1";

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

// Removed from this history: it came from another project and was rewritten later.

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_lowercase();
    let start = lower.find("<title>")?;
    let end = lower[start + 7..].find("</title>")?;
    Some(
        html[start + 7..start + 7 + end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn truncate_chars(value: String, max_chars: usize) -> String {
    if max_chars == 0 {
        return value;
    }
    if value.chars().count() <= max_chars {
        return value;
    }
    format!("{}…", value.chars().take(max_chars).collect::<String>())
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
