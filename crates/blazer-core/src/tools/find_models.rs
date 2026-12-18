//! `find_generation_models`: the read-only catalog search, wired to the tool
//! call. The searching itself lives in `blazer_common::generation::find`; this
//! module parses the call, points the search at the bases the environment
//! names (the same overrides the generation client uses, so a test or a mirror
//! needs no code change) and hands the model the rendered answer.
//!
//! Nothing here spends money or writes a file: the search only reads catalogs,
//! which is why the tool asks nobody's approval.

use anyhow::{anyhow, bail, Result};
use blazer_common::generation::{
    find::{find_generation_models, render_find_outcome, FindBases, FindRequest},
    GenerationKind, GenerationOperation,
};
use serde_json::Value;

/// Parse the call into a request. A contradictory or unreadable call is
/// refused here, before any catalog is asked: those are the model's to fix.
fn parse_request(args: &Value) -> Result<FindRequest> {
    let kind = match args.get("kind").and_then(Value::as_str) {
        Some("image") => GenerationKind::Image,
        Some("video") => GenerationKind::Video,
        Some(other) => bail!("kind must be \"image\" or \"video\", not «{other}»"),
        None => bail!("missing kind: \"image\" or \"video\""),
    };
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let operation = match args.get("operation").and_then(Value::as_str) {
        None => None,
        Some(name) => {
            let parsed: std::result::Result<GenerationOperation, _> =
                serde_json::from_value(Value::String(name.to_string()));
            match parsed {
                Ok(operation) => {
                    if operation.kind() != kind {
                        bail!(
                            "operation «{name}» is a {} operation, not {}",
                            operation.kind().as_str(),
                            kind.as_str()
                        );
                    }
                    Some(operation)
                }
                Err(_) => bail!(
                    "unknown operation «{name}»: t2i, edit, t2v, i2v, ref, v2v or continue"
                ),
            }
        }
    };
    let max_price = match args.get("max_price") {
        None => None,
        Some(value) => {
            let price = value
                .as_f64()
                .ok_or_else(|| anyhow!("max_price must be a number of dollars"))?;
            if price <= 0.0 {
                bail!("max_price must be positive");
            }
            Some(price)
        }
    };
    Ok(FindRequest {
        kind,
        query,
        operation,
        max_price,
    })
}

/// The tool call: search both catalogs and answer in words.
pub async fn find(args: &Value) -> Result<String> {
    let request = parse_request(args)?;
    let bases = FindBases::from_env();
    let outcome = find_generation_models(&request, &bases).await;
    Ok(render_find_outcome(&request, &outcome))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Env vars are process-wide; the tests that set them take turns on the
    /// lock every tool test shares (tools::TEST_ENV_LOCK), or this module and
    /// the generate tests would mutate FAL_KEY under each other.
    use crate::tools::TEST_ENV_LOCK as ENV;

    #[test]
    fn a_call_without_a_kind_or_with_a_contradictory_operation_is_refused() {
        let error = parse_request(&json!({"query": "x"})).unwrap_err();
        assert!(error.to_string().contains("kind"), "{error}");
        let error = parse_request(&json!({"kind": "audio"})).unwrap_err();
        assert!(error.to_string().contains("image"), "{error}");
        let error = parse_request(&json!({"kind": "image", "operation": "t2v"})).unwrap_err();
        assert!(error.to_string().contains("video"), "{error}");
        let error = parse_request(&json!({"kind": "video", "operation": "fly"})).unwrap_err();
        assert!(error.to_string().contains("t2i"), "{error}");
        let error = parse_request(&json!({"kind": "image", "max_price": -1})).unwrap_err();
        assert!(error.to_string().contains("positive"), "{error}");
        // The operation spellings the schema advertises all parse.
        for (kind, op) in [
            ("image", "t2i"),
            ("image", "edit"),
            ("video", "t2v"),
            ("video", "i2v"),
            ("video", "ref"),
            ("video", "v2v"),
            ("video", "continue"),
        ] {
            let request = parse_request(&json!({"kind": kind, "operation": op})).unwrap();
            assert_eq!(request.kind.as_str(), kind);
            assert!(request.operation.is_some(), "{op}");
        }
        let request = parse_request(&json!({"kind": "video", "query": " clip ", "max_price": 0.5}))
            .unwrap();
        assert_eq!(request.query, "clip");
        assert_eq!(request.max_price, Some(0.5));
    }

    /// A throwaway HTTP server: the handler sees the request target (path +
    /// query) and answers (status, body).
    async fn fake_server(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = std::sync::Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let handler = handler.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = request
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    let (status, body) = handler(&target);
                    let reply = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(reply.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    /// The whole tool call against pretend catalogs, the way the executor
    /// runs it: bases and key from the environment.
    #[tokio::test]
    async fn the_tool_call_searches_both_catalogs_and_answers_in_words() {
        let _env = ENV.lock().await;
        let fal_listing = json!({"models":[{
            "endpoint_id": "acme/clip/image-to-video",
            "metadata": {
                "display_name": "Acme Clip",
                "category": "image-to-video",
                "description": "clips"
            },
            "openapi": {
                "openapi": "3.0.0",
                "info": {
                    "title": "T",
                    "x-fal-metadata": {
                        "endpointId": "acme/clip/image-to-video",
                        "category": "image-to-video"
                    }
                },
                "components": {"schemas": {"Input": {
                    "required": ["prompt"],
                    "properties": {
                        "prompt": {"type": "string"},
                        "duration": {"type": "string", "enum": ["5", "10"]},
                        "resolution": {"type": "string", "enum": ["720p"]}
                    }
                }}}
            }
        }],"next_cursor":null,"has_more":false})
        .to_string();
        let fal = fake_server(move |target| {
            if target.starts_with("/v1/models/pricing") {
                (
                    200,
                    r#"{"prices":[{"endpoint_id":"acme/clip/image-to-video","unit_price":0.08,"unit":"second","currency":"USD"}]}"#
                        .to_string(),
                )
            } else if target.starts_with("/v1/models") {
                (200, fal_listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        let or_listing = r#"{"data":[{"id":"acme/or-clip","name":"Acme OR Clip","supported_durations":[4],"supported_resolutions":["720p"],"supported_aspect_ratios":["16:9"],"input_modalities":[{"type":"text"}],"output_modalities":[{"type":"video"}],"pricing_skus":{"video_output_seconds_720p":"0.05"}}]}"#;
        let or = fake_server(move |target| {
            if target.starts_with("/api/v1/videos/models") {
                (200, or_listing.to_string())
            } else {
                (404, "{}".to_string())
            }
        })
        .await;
        std::env::set_var("BLAZER_FAL_MODELS_URL", format!("{fal}/v1/models"));
        std::env::set_var("BLAZER_FAL_PRICING_URL", format!("{fal}/v1/models/pricing"));
        std::env::set_var("BLAZER_OPENROUTER_BASE", format!("{or}/api/v1"));
        std::env::set_var("FAL_KEY", "test-key-not-real");
        blazer_common::generation::find::forget_find_cache();
        blazer_common::generation::pricing::forget_fal_prices();

        let text = find(&json!({"kind": "video", "query": "clip", "operation": "i2v"}))
            .await
            .unwrap();

        for var in [
            "BLAZER_FAL_MODELS_URL",
            "BLAZER_FAL_PRICING_URL",
            "BLAZER_OPENROUTER_BASE",
            "FAL_KEY",
        ] {
            std::env::remove_var(var);
        }
        blazer_common::generation::find::forget_find_cache();
        blazer_common::generation::pricing::forget_fal_prices();

        assert!(text.contains("acme/clip/image-to-video"), "{text}");
        assert!(text.contains("$0.08 per second"), "{text}");
        assert!(text.contains("durations: 5, 10"), "{text}");
        // The operation narrows the OpenRouter side too: the OR clip only
        // takes text, so an image-to-video search leaves it out.
        assert!(!text.contains("acme/or-clip"), "{text}");
    }

    #[tokio::test]
    async fn a_catalog_that_is_down_is_said_in_words_and_the_call_still_answers() {
        let _env = ENV.lock().await;
        // Nothing listens on these ports.
        let dead = || async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            drop(listener);
            format!("http://{addr}")
        };
        let fal = dead().await;
        let or = dead().await;
        std::env::set_var("BLAZER_FAL_MODELS_URL", format!("{fal}/v1/models"));
        std::env::set_var("BLAZER_OPENROUTER_BASE", format!("{or}/api/v1"));
        std::env::remove_var("BLAZER_FAL_PRICING_URL");
        std::env::set_var("FAL_KEY", "test-key-not-real");
        blazer_common::generation::find::forget_find_cache();

        let text = find(&json!({"kind": "image", "query": "anything"}))
            .await
            .unwrap();

        for var in ["BLAZER_FAL_MODELS_URL", "BLAZER_OPENROUTER_BASE", "FAL_KEY"] {
            std::env::remove_var(var);
        }
        blazer_common::generation::find::forget_find_cache();

        assert!(text.contains("No models found"), "{text}");
        assert!(text.contains("fal"), "{text}");
        assert!(text.contains("OpenRouter"), "{text}");
    }
}
