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

pub async fn web_fetch(args: &Value) -> anyhow::Result<String> {
    let url = outbound_url(args)?;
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
    let max_chars = args
        .get("max_chars")
        .and_then(|value| value.as_u64())
        .map(|value| value as usize)
        .unwrap_or(16_000)
        .clamp(512, 100_000);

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

    let bytes = response.bytes().await?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err(anyhow::anyhow!(
            "web_fetch response too large ({} bytes, limit {} bytes)",
            bytes.len(),
            MAX_RESPONSE_BYTES
        ));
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

async fn search_exa(query: &str, max_results: usize) -> anyhow::Result<String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(25_000))
        .build()?;

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "web_search_exa",
            "arguments": {
                "query": query,
                "type": "auto",
                "numResults": max_results,
                "livecrawl": "fallback",
                "contextMaxCharacters": 12000
            }
        }
    });

    let response = client
        .post("https://mcp.exa.ai/mcp")
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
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

    let text = response.text().await?;
    for line in text.lines() {
        if let Some(payload) = line.strip_prefix("data: ") {
            let json: Value = serde_json::from_str(payload)?;
            if let Some(result) = json
                .get("result")
                .and_then(|value| value.get("content"))
                .and_then(|value| value.as_array())
                .and_then(|items| items.first())
                .and_then(|item| item.get("text"))
                .and_then(|value| value.as_str())
            {
                return Ok(format!(
                    "# WebSearch\n- Provider: exa\n- Query: {}\n\n{}",
                    query, result
                ));
            }
        }
    }

    Ok(format!(
        "# WebSearch\n- Provider: exa\n- Query: {}\n\nNo search results found.",
        query
    ))
}

async fn search_brave(query: &str, max_results: usize, api_key: &str) -> anyhow::Result<String> {
    let client = reqwest::Client::new();
    let count = max_results.to_string();
    let response = client
        .get("https://api.search.brave.com/res/v1/web/search")
        .header("Accept", "application/json")
        .header("Accept-Encoding", "gzip")
        .header("X-Subscription-Token", api_key)
        .query(&[("q", query), ("count", count.as_str())])
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "Brave Search returned HTTP {}: {}",
            status.as_u16(),
            body
        ));
    }

    let json: Value = response.json().await?;
    let mut output = format!("# WebSearch\n- Provider: brave\n- Query: {}\n\n", query);
    let mut found = 0usize;

    if let Some(items) = json
        .get("web")
        .and_then(|value| value.get("results"))
        .and_then(|value| value.as_array())
    {
        for (index, item) in items.iter().take(max_results).enumerate() {
            let title = item
                .get("title")
                .and_then(|value| value.as_str())
                .unwrap_or("(No title)");
            let url = item
                .get("url")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let snippet = item
                .get("description")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            output.push_str(&format!(
                "{}. {}\n   URL: {}\n   {}\n\n",
                index + 1,
                title,
                url,
                snippet
            ));
            found += 1;
        }
    }

    if found == 0 {
        output.push_str("No search results found.");
    }

    Ok(output)
}

async fn search_duckduckgo(query: &str, max_results: usize) -> anyhow::Result<String> {
    let client = reqwest::Client::new();
    let response = client
        .get("https://api.duckduckgo.com/")
        .header(
            reqwest::header::USER_AGENT,
            "Blazer/0.1 (+https://localhost)",
        )
        .query(&[
            ("q", query),
            ("format", "json"),
            ("no_html", "1"),
            ("skip_disambig", "1"),
        ])
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "DuckDuckGo returned HTTP {}: {}",
            status.as_u16(),
            body
        ));
    }

    let json: Value = response.json().await?;
    let mut output = format!(
        "# WebSearch\n- Provider: duckduckgo_instant_answer\n- Query: {}\n\n",
        query
    );
    let mut found = 0usize;

    if let Some(abstract_text) = json.get("Abstract").and_then(|value| value.as_str()) {
        if !abstract_text.trim().is_empty() {
            let source = json
                .get("AbstractSource")
                .and_then(|value| value.as_str())
                .unwrap_or("DuckDuckGo");
            let url = json
                .get("AbstractURL")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            output.push_str(&format!(
                "1. {}\n   URL: {}\n   {}\n\n",
                source, url, abstract_text
            ));
            found += 1;
        }
    }

    if let Some(topics) = json.get("RelatedTopics").and_then(|value| value.as_array()) {
        for topic in topics.iter().take(max_results.saturating_sub(found)) {
            if let Some(text) = topic.get("Text").and_then(|value| value.as_str()) {
                let url = topic
                    .get("FirstURL")
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                if !text.trim().is_empty() {
                    output.push_str(&format!("{}. {}\n   URL: {}\n\n", found + 1, text, url));
                    found += 1;
                }
            }
        }
    }

    if found == 0 {
        output.push_str(
            "No instant-answer search results found. Configure BRAVE_SEARCH_API_KEY for fuller web search results.",
        );
    }

    Ok(output)
}

pub async fn web_search(args: &Value) -> anyhow::Result<String> {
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

    let provider = args
        .get("provider")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_ascii_lowercase());

    if provider.as_deref() == Some("exa") {
        return search_exa(query, max_results).await;
    }

    if let Ok(api_key) = std::env::var("BRAVE_SEARCH_API_KEY") {
        let api_key = api_key.trim();
        if !api_key.is_empty() {
            return search_brave(query, max_results, api_key).await;
        }
    }

    if provider.is_none() || provider.as_deref() == Some("auto") {
        if let Ok(result) = search_exa(query, max_results).await {
            return Ok(result);
        }
    }

    if provider.as_deref() == Some("brave") {
        return Err(anyhow::anyhow!(
            "Brave search requested but BRAVE_SEARCH_API_KEY is not configured"
        ));
    }

    search_duckduckgo(query, max_results).await
}
