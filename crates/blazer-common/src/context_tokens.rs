//! The provider's own tokenizer, asked instead of assumed.
//!
//! `/status` publishes a breakdown of the context window, and the biggest row
//! of it is the system prompt: tool definitions, permission rules, the
//! workspace prompt. Until now that row was an estimate (`chars / 4`-ish),
//! while the total next to it was the provider's real count — which is how a
//! fresh session could show 29.4k real against 17.2k of estimated parts
//! (live, 2026-11-30). The parts did not add up to the whole, and the person
//! reading had no way to tell which figure to believe.
//!
//! A llama.cpp server answers two endpoints that close that gap:
//!
//! - `POST /apply-template` with `{"messages": [...]}` returns
//!   `{"prompt": "..."}` — the text the model is actually asked, template and
//!   turn markers included.
//! - `POST /tokenize` with `{"content": "..."}` returns `{"tokens": [...]}` —
//!   the model's own token count for a string.
//!
//! Neither one loads the model or bills a token, but `/tokenize` is a
//! llama.cpp extension: on any other provider both calls answer 404, and the
//! caller must fall back to the estimate (never to a wrong "real" figure).
//! That is why every function here returns `Option`/`Result` and nothing here
//! decides what to display.

/// The template endpoint for a provider that serves an OpenAI-style
/// `base_url` (`http://host:port/v1`). llama.cpp serves both the `/v1`
/// compatibility surface and these extensions at the root, so a trailing
/// `/v1` is dropped before joining.
pub fn apply_template_endpoint(base_url: &str) -> Option<String> {
    Some(join_root(base_url, "apply-template"))
}

/// The tokenizer endpoint, joined the same way as [`apply_template_endpoint`].
pub fn tokenize_endpoint(base_url: &str) -> Option<String> {
    Some(join_root(base_url, "tokenize"))
}

fn join_root(base_url: &str, path: &str) -> String {
    let mut base = base_url.trim().trim_end_matches('/').to_string();
    if let Some(stripped) = base.strip_suffix("/v1") {
        base = stripped.trim_end_matches('/').to_string();
    }
    format!("{base}/{path}")
}

/// Body of `/apply-template`: the conversation so far. One system message is
/// all `/status` needs — the figure it publishes is the system prompt's.
pub fn apply_template_body(system_prompt: &str) -> serde_json::Value {
    serde_json::json!({
        "messages": [{ "role": "system", "content": system_prompt }],
    })
}

/// Body of `/tokenize`. `add_special` stays false: the template already put
/// the BOS where it belongs, and counting it twice would inflate the figure
/// this module exists to make exact.
pub fn tokenize_body(content: &str) -> serde_json::Value {
    serde_json::json!({ "content": content, "add_special": false })
}

/// `{"prompt": "..."}` → the rendered prompt.
pub fn prompt_from_template_body(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value
        .get("prompt")
        .and_then(|prompt| prompt.as_str())
        .map(str::to_string)
}

/// `{"tokens": [1, 2, 3]}` → `3`. Anything else is `None` rather than `0`:
/// a body this shape could not have produced can never be published as a
/// measured figure.
pub fn token_count_from_body(body: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value
        .get("tokens")
        .and_then(|tokens| tokens.as_array())
        .map(|tokens| tokens.len() as u64)
}

/// Count `system_prompt` with the provider's own tokenizer.
///
/// Renders the prompt through the chat template first when the server offers
/// it, and tokenizes the raw text otherwise. Errors (404 on a provider that
/// has no such endpoint, a timeout, a body of the wrong shape) come back as
/// `Err` so the caller keeps estimating instead of showing an invented number.
pub async fn count_prompt_tokens(base_url: &str, system_prompt: &str) -> Result<u64, String> {
    if system_prompt.trim().is_empty() {
        return Err("empty prompt".to_string());
    }
    let client = crate::llm::provider_client_builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|error| format!("client: {error}"))?;

    let rendered = match apply_template_endpoint(base_url) {
        Some(url) => {
            let response = client
                .post(&url)
                .json(&apply_template_body(system_prompt))
                .send()
                .await;
            match response {
                Ok(response) if response.status().is_success() => response
                    .text()
                    .await
                    .ok()
                    .and_then(|body| prompt_from_template_body(&body))
                    .unwrap_or_else(|| system_prompt.to_string()),
                // No template endpoint: the raw text is still countable.
                _ => system_prompt.to_string(),
            }
        }
        None => return Err("no base_url".to_string()),
    };

    let url = tokenize_endpoint(base_url).ok_or_else(|| "no base_url".to_string())?;
    let response = client
        .post(&url)
        .json(&tokenize_body(&rendered))
        .send()
        .await
        .map_err(|error| format!("tokenize: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("tokenize: HTTP {}", response.status()));
    }
    let body = response
        .text()
        .await
        .map_err(|error| format!("tokenize body: {error}"))?;
    token_count_from_body(&body).ok_or_else(|| "tokenize: unexpected body".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_endpoints_drop_the_v1_the_way_llamacpp_serves_them() {
        for base in [
            "http://localhost:8081",
            "http://localhost:8081/",
            "http://localhost:8081/v1",
            "http://localhost:8081/v1/",
        ] {
            assert_eq!(
                tokenize_endpoint(base).unwrap(),
                "http://localhost:8081/tokenize",
                "base {base} must join the root"
            );
            assert_eq!(
                apply_template_endpoint(base).unwrap(),
                "http://localhost:8081/apply-template"
            );
        }
    }

    #[test]
    fn the_request_bodies_are_the_ones_llamacpp_documents() {
        assert_eq!(
            apply_template_body("be brief"),
            serde_json::json!({"messages": [{"role": "system", "content": "be brief"}]})
        );
        assert_eq!(
            tokenize_body("be brief"),
            serde_json::json!({"content": "be brief", "add_special": false})
        );
    }

    #[test]
    fn a_token_array_is_counted_and_a_foreign_body_is_refused() {
        assert_eq!(
            token_count_from_body(r#"{"tokens": [1, 2, 3, 4]}"#),
            Some(4)
        );
        assert_eq!(token_count_from_body(r#"{"tokens": []}"#), Some(0));
        assert_eq!(token_count_from_body(r#"{"n_tokens": 4}"#), None);
        assert_eq!(token_count_from_body(r#"{"tokens": 4}"#), None);
        assert_eq!(token_count_from_body("<html>404</html>"), None);
    }

    #[test]
    fn the_rendered_prompt_is_read_back_and_its_absence_is_not_a_prompt() {
        assert_eq!(
            prompt_from_template_body(r#"{"prompt": "<s>[INST] hi [/INST]"}"#).as_deref(),
            Some("<s>[INST] hi [/INST]")
        );
        assert_eq!(prompt_from_template_body(r#"{"content": "hi"}"#), None);
        assert_eq!(prompt_from_template_body(""), None);
    }
}
