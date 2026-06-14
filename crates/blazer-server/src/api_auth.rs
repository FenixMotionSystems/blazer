use axum::{
    extract::Request,
    http::{header::AUTHORIZATION, StatusCode},
    middleware::Next,
    response::Response,
};
use std::sync::Arc;

pub type ApiToken = Option<Arc<str>>;

pub fn from_env() -> ApiToken {
    std::env::var("BLAZER_API_TOKEN")
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .map(Arc::<str>::from)
}

fn token_matches(expected: &str, supplied: &str) -> bool {
    if expected.len() != supplied.len() {
        return false;
    }

    expected
        .as_bytes()
        .iter()
        .zip(supplied.as_bytes())
        .fold(0_u8, |diff, (left, right)| diff | (left ^ right))
        == 0
}

pub fn query_token_is_valid(expected: &ApiToken, supplied: Option<&str>) -> bool {
    expected
        .as_deref()
        .map(|expected| supplied.is_some_and(|supplied| token_matches(expected, supplied)))
        .unwrap_or(true)
}

fn bearer_token(req: &Request) -> Option<&str> {
    req.headers()
        .get(AUTHORIZATION)
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty())
}

fn asset_query_token_is_valid(expected: &ApiToken, req: &Request) -> bool {
    if req.method() != axum::http::Method::GET {
        return false;
    }
    let path = req.uri().path();
    if !path.starts_with("/api/files/download/") && !path.starts_with("/api/artifacts/download/") {
        return false;
    }

    let supplied = req.uri().query().and_then(|query| {
        query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == "token").then_some(value)
        })
    });
    expected.as_deref().is_some_and(|expected| {
        supplied.is_some_and(|supplied| {
            let normalized = supplied.replace('+', " ");
            urlencoding::decode(&normalized)
                .ok()
                .is_some_and(|supplied| token_matches(expected, supplied.as_ref()))
        })
    })
}

pub async fn require_token(
    expected: ApiToken,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let bearer_valid = expected
        .as_deref()
        .is_some_and(|expected| bearer_token(&req).is_some_and(|token| token_matches(expected, token)));
    if expected.is_some() && !bearer_valid && !asset_query_token_is_valid(&expected, &req) {
        return Err(StatusCode::UNAUTHORIZED);
    }

    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_auth_is_noop_when_unconfigured() {
        assert!(query_token_is_valid(&None, None));
        assert!(query_token_is_valid(&None, Some("anything")));
    }

    #[test]
    fn query_auth_requires_exact_token_when_configured() {
        let expected = Some(Arc::<str>::from("secret"));
        assert!(query_token_is_valid(&expected, Some("secret")));
        assert!(!query_token_is_valid(&expected, None));
        assert!(!query_token_is_valid(&expected, Some("wrong")));
        assert!(!query_token_is_valid(&expected, Some("secret ")));
    }

    #[test]
    fn bearer_auth_requires_exact_scheme_and_token() {
        let request = |value: Option<&str>| {
            let mut builder = Request::builder();
            if let Some(value) = value {
                builder = builder.header(AUTHORIZATION, value);
            }
            builder.body(axum::body::Body::empty()).unwrap()
        };

        assert_eq!(bearer_token(&request(Some("Bearer secret"))), Some("secret"));
        assert_eq!(bearer_token(&request(Some("bearer secret"))), None);
        assert_eq!(bearer_token(&request(Some("Bearer "))), None);
        assert_eq!(bearer_token(&request(None)), None);
    }

    #[test]
    fn query_token_is_limited_to_download_gets() {
        let expected = Some(Arc::<str>::from("secret value"));
        let request = |method, uri| {
            Request::builder()
                .method(method)
                .uri(uri)
                .body(axum::body::Body::empty())
                .unwrap()
        };

        assert!(asset_query_token_is_valid(
            &expected,
            &request("GET", "/api/files/download/session/file?token=secret%20value"),
        ));
        assert!(asset_query_token_is_valid(
            &expected,
            &request("GET", "/api/artifacts/download/session/file?token=secret+value"),
        ));
        assert!(!asset_query_token_is_valid(
            &expected,
            &request("POST", "/api/files/download/session/file?token=secret%20value"),
        ));
        assert!(!asset_query_token_is_valid(
            &expected,
            &request("GET", "/api/mcp?token=secret%20value"),
        ));
    }
}
