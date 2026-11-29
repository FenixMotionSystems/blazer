//! Client and wire types for llama.cpp's `/v1/systemone` decision endpoint.
//!
//! A "decision model" does not generate prose: it answers a fixed set of
//! calibrated yes/no (`noul`) questions in one pass, and the caller turns the
//! probabilities into a verdict. This is the transport used by the P4
//! auto-mode reviewer (`blazer-core::reviewer`) — the core holds the trait and
//! the questions, this crate holds the HTTP shape, and the surfaces
//! (TUI/server) wire one to the other.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One question put to the model. Only `noul` (a yes/no probability) is used by
/// the reviewer; the API also knows `choice` and `score`, but neither is needed
/// here so neither is modelled.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SystemOneQuestion {
    Noul { instructions: String },
}

impl SystemOneQuestion {
    pub fn noul(instructions: impl Into<String>) -> Self {
        SystemOneQuestion::Noul {
            instructions: instructions.into(),
        }
    }
}

/// The body of `POST /v1/systemone`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemOneRequest {
    pub state: String,
    pub questions: BTreeMap<String, SystemOneQuestion>,
}

/// One answer in `POST /v1/systemone`'s response. Modelled as a tolerant struct
/// rather than a tagged enum: the response comes from a model service we do not
/// control, and an unexpected `type` must not make the whole decision fail to
/// parse — `noul()` is simply `None` for anything that is not a yes/no answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemOneAnswer {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noul: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criteria: Option<BTreeMap<String, String>>,
}

impl SystemOneAnswer {
    /// P("yes") for a `noul` answer, or `None` when the answer is of another
    /// kind (or absent).
    pub fn noul(&self) -> Option<f64> {
        self.noul
    }
}

/// The response body of `POST /v1/systemone`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemOneResponse {
    pub model: String,
    pub answers: BTreeMap<String, SystemOneAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<serde_json::Value>,
}

impl SystemOneResponse {
    pub fn noul(&self, question_id: &str) -> Option<f64> {
        self.answers
            .get(question_id)
            .and_then(SystemOneAnswer::noul)
    }
}

/// The canonical URL of the endpoint for a provider whose `base_url` is the
/// provider root (e.g. `http://d1-decision:8080`).
///
/// A `base_url` that already ends in `/v1` — which is what the direct provider
/// catalog stores for every OpenAI-compatible entry — is not doubled into
/// `/v1/v1/systemone`.
pub fn systemone_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    format!("{base}/v1/systemone")
}

/// `POST` a decision request to a full URL and parse the response. Failures
/// (transport, non-2xx, unparseable body) are returned as errors so the caller
/// can fail closed — the reviewer must never retry long or invent an answer.
pub async fn post_systemone(
    client: &reqwest::Client,
    url: &str,
    request: &SystemOneRequest,
) -> anyhow::Result<SystemOneResponse> {
    let response = client.post(url).json(request).send().await?;
    let status = response.status();
    let body = response.text().await?;
    if !status.is_success() {
        anyhow::bail!("systemone request failed with {status}: {body}");
    }
    let parsed: SystemOneResponse = serde_json::from_str(&body)?;
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_serializes_to_the_wire_shape() {
        let request = SystemOneRequest {
            state: "los mensajes de la persona".to_string(),
            questions: BTreeMap::from([(
                "fuera_de_lo_pedido".to_string(),
                SystemOneQuestion::noul("¿va más allá de lo pedido?"),
            )]),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"state":"los mensajes de la persona","questions":{"fuera_de_lo_pedido":{"type":"noul","instructions":"¿va más allá de lo pedido?"}}}"#
        );
    }

    #[test]
    fn response_parses_the_documented_shape() {
        let json = r#"{"model":"d1-2B","answers":{"fuera_de_lo_pedido":{"type":"noul","noul":0.97}},"usage":{"prompt_tokens":10}}"#;
        let response: SystemOneResponse = serde_json::from_str(json).unwrap();
        assert_eq!(response.model, "d1-2B");
        assert_eq!(response.noul("fuera_de_lo_pedido"), Some(0.97));
        assert_eq!(response.noul("missing"), None);
    }

    #[test]
    fn an_answer_of_an_unknown_kind_is_still_parseable() {
        let json = r#"{"model":"m","answers":{"q":{"type":"choice","choice":"a"}}}"#;
        let response: SystemOneResponse = serde_json::from_str(json).unwrap();
        assert_eq!(
            response.noul("q"),
            None,
            "a choice answer has no yes/no probability"
        );
    }

    #[test]
    fn systemone_url_trims_and_appends() {
        assert_eq!(
            systemone_url("http://d1-decision:8080"),
            "http://d1-decision:8080/v1/systemone"
        );
        assert_eq!(
            systemone_url("http://d1-decision:8080/"),
            "http://d1-decision:8080/v1/systemone"
        );
        // A direct-catalog base URL already ends in `/v1`; appending another
        // would 404 on every review.
        assert_eq!(
            systemone_url("http://localhost:1234/v1"),
            "http://localhost:1234/v1/systemone"
        );
        assert_eq!(
            systemone_url("http://localhost:1234/v1/"),
            "http://localhost:1234/v1/systemone"
        );
    }

    /// The client must POST the exact wire shape to `{base}/v1/systemone`, so
    /// the decision service (which is not OpenAI-shaped) receives exactly what
    /// it expects. A tiny in-process listener plays the server.
    #[tokio::test]
    async fn client_posts_the_exact_request_and_reads_the_response() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(
                request.starts_with("POST /v1/systemone HTTP/1.1"),
                "unexpected request: {request}"
            );
            assert!(
                request.contains("\"state\":\"la persona pide X\""),
                "state present: {request}"
            );
            assert!(
                request.contains("\"type\":\"noul\""),
                "noul question present: {request}"
            );
            let body =
                r#"{"model":"d1-2B","answers":{"q":{"type":"noul","noul":0.12}},"usage":{}}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
        });

        let client = reqwest::Client::new();
        let request = SystemOneRequest {
            state: "la persona pide X".to_string(),
            questions: BTreeMap::from([("q".to_string(), SystemOneQuestion::noul("¿sí o no?"))]),
        };
        let url = systemone_url(&format!("http://{addr}"));
        let response = post_systemone(&client, &url, &request).await.unwrap();

        assert_eq!(response.model, "d1-2B");
        assert_eq!(response.noul("q"), Some(0.12));
        server.join().unwrap();
    }
}
