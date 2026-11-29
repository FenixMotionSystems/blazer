//! Linking a ChatGPT account from the TUI in **direct** mode.
//!
//! Server mode uses the device-code flow for a reason worth repeating here:
//! the issuer's allow-list holds the literal string
//! `http://localhost:1455/auth/callback`, and `localhost` names whichever
//! machine runs the *browser*. For a server on another box that redirect can
//! never arrive, so the code has to travel by hand.
//!
//! In direct mode the TUI and the browser are the same machine, so the
//! redirect works — and it is the better flow: nothing to read off a screen
//! and retype.
//!
//! The credential is stored in the `tui` namespace, not `server`. They are
//! different accounts on different machines and must not overwrite each other.

use super::*;
use blazer_common::chatgpt_oauth as oauth;

/// Where a locally-linked account lives. Deliberately not `server`.
const NAMESPACE: &str = "tui";
const PROVIDER_ID: &str = "chatgpt";

/// How long to wait at the callback before giving up.
///
/// Long enough to find a password and a second factor; short enough that a
/// forgotten tab does not leave a socket bound to 1455 all afternoon, which
/// would make the next attempt fail for a reason nobody would guess.
const CALLBACK_TIMEOUT_SECS: u64 = 300;

/// A one-shot loopback listener for the redirect.
///
/// Bound to `127.0.0.1` and never `0.0.0.0`: this port receives an
/// authorization code, and binding it to every interface would offer that to
/// the network.
async fn wait_for_callback(
    listener: tokio::net::TcpListener,
    lang: &unic_langid::LanguageIdentifier,
) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let accept = listener.accept();
    let (mut socket, _) = tokio::time::timeout(
        std::time::Duration::from_secs(CALLBACK_TIMEOUT_SECS),
        accept,
    )
    .await
    .map_err(|_| i18n::t_simple(lang, "chatgpt-direct-callback-timeout").to_string())?
    .map_err(|error| error.to_string())?;

    let mut buf = vec![0u8; 8192];
    let read = socket
        .read(&mut buf)
        .await
        .map_err(|error| error.to_string())?;
    let request = String::from_utf8_lossy(&buf[..read]).to_string();

    let query = query_from_request_line(&request).map(str::to_string);

    // Answer before returning, so the person is not left staring at a browser
    // error while the terminal quietly succeeded.
    let body = format!(
        "<html><body style=\"font-family:system-ui;padding:40px\">\
                <h2>{}</h2><p>{}</p>\
                </body></html>",
        i18n::t_simple(lang, "chatgpt-direct-callback-title"),
        i18n::t_simple(lang, "chatgpt-direct-callback-body"),
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;

    query.ok_or_else(|| i18n::t_simple(lang, "chatgpt-direct-callback-no-code").to_string())
}

/// The query string out of an HTTP request line.
///
/// `GET /auth/callback?code=…&state=… HTTP/1.1` → `code=…&state=…`.
/// Anything else — a path with no query, a health probe, a browser asking for
/// a favicon — yields nothing rather than an empty string, so the caller can
/// tell "no code arrived" from "a code arrived and was empty".
fn query_from_request_line(request: &str) -> Option<&str> {
    request
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .split_once('?')
        .map(|(_, query)| query)
        .filter(|query| !query.is_empty())
}

impl App {
    /// Whether this machine holds a linked ChatGPT account.
    ///
    /// Reads the store rather than caching in `App`: linking happens in a
    /// blocking call inside the same frame that asks, so a cached flag would be
    /// stale exactly when it is consulted. `false` on a store that will not
    /// open — an unreadable store cannot authenticate anything, so offering to
    /// link is the useful answer.
    pub(super) fn chatgpt_account_linked() -> bool {
        blazer_common::auth::AuthStore::load()
            .ok()
            .is_some_and(|store| store.get_oauth_token(NAMESPACE, PROVIDER_ID).is_some())
    }

    /// `/chatgpt` in direct mode: browser, loopback, done.
    pub(super) fn link_chatgpt_direct(&mut self) -> String {
        // The flow runs in a blocking block that must not capture `self`, so
        // the language is taken out first.
        let lang = self.lang.clone();
        let pkce = oauth::generate_pkce();
        // The state is CSRF protection, not decoration: without checking it,
        // any page the browser visits could hand us a code for someone else's
        // account and we would store it as this user's.
        let expected_state = oauth::generate_pkce().code_challenge;
        let url = oauth::build_authorize_url(oauth::DEFAULT_ISSUER, &pkce, &expected_state);
        // Keep a manual escape hatch even when the desktop opener is missing.
        // The callback URL is single-use, so copying this before attempting to
        // open it is more useful than reporting it after the listener is gone.
        let url_copied = try_copy_to_clipboard(&url);

        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                // Bind BEFORE opening the browser. The other order races: a fast
                // redirect can arrive at a port nobody is listening on yet, and
                // the user sees a connection error for a login that worked.
                let listener = match tokio::net::TcpListener::bind((
                    std::net::Ipv4Addr::LOCALHOST,
                    oauth::CALLBACK_PORT,
                ))
                .await
                {
                    Ok(listener) => listener,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-bind-failed",
                            &[
                                ("port", &oauth::CALLBACK_PORT),
                                ("error", &error.to_string()),
                            ],
                        )
                        .to_string()
                    }
                };

                if !open_external(&url) {
                    return if url_copied {
                        i18n::t(
                            &lang,
                            "chatgpt-direct-open-failed-copied",
                            &[("port", &oauth::CALLBACK_PORT)],
                        )
                        .to_string()
                    } else {
                        format!(
                            "{}\n{url}",
                            i18n::t_simple(&lang, "chatgpt-direct-open-failed")
                        )
                    };
                }

                let query = match wait_for_callback(listener, &lang).await {
                    Ok(query) => query,
                    Err(error) => {
                        return i18n::t(&lang, "chatgpt-direct-cancelled", &[("error", &error)])
                            .to_string()
                    }
                };

                let (code, state) = match oauth::parse_callback_query(&query) {
                    Ok(pair) => pair,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-callback-invalid",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                if state != expected_state {
                    return i18n::t_simple(&lang, "chatgpt-direct-state-mismatch").to_string();
                }

                let client = reqwest::Client::new();
                let form = oauth::exchange_code_form(&code, &pkce);
                let response = match client
                    .post(oauth::token_endpoint(oauth::DEFAULT_ISSUER))
                    .form(&form)
                    .send()
                    .await
                {
                    Ok(response) => response,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-exchange-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                if !response.status().is_success() {
                    let status = response.status().as_u16();
                    let body = response.text().await.unwrap_or_default();
                    return i18n::t(
                        &lang,
                        "chatgpt-direct-rejected",
                        &[("status", &status), ("body", &body)],
                    )
                    .to_string();
                }
                let tokens = match response.json::<oauth::TokenResponse>().await {
                    Ok(parsed) => {
                        oauth::StoredTokens::from_response(parsed, chrono::Utc::now().timestamp())
                    }
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-token-unreadable",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };

                let mut store = match blazer_common::auth::AuthStore::load() {
                    Ok(store) => store,
                    Err(error) => {
                        return i18n::t(
                            &lang,
                            "chatgpt-direct-store-open-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                };
                store.set_oauth_token(NAMESPACE, PROVIDER_ID, tokens.to_credential());
                match store.save() {
                    Ok(_) => i18n::t_simple(&lang, "chatgpt-direct-linked").to_string(),
                    Err(error) => {
                        i18n::t(
                            &lang,
                            "chatgpt-direct-save-failed",
                            &[("error", &error.to_string())],
                        )
                        .to_string()
                    }
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_comes_out_of_the_request_line() {
        let request =
            "GET /auth/callback?code=abc&state=xyz HTTP/1.1\r\nHost: localhost:1455\r\n\r\n";
        assert_eq!(query_from_request_line(request), Some("code=abc&state=xyz"));
    }

    #[test]
    fn a_request_without_a_query_is_not_a_callback() {
        // Browsers ask for /favicon.ico on their own. Treating that as an empty
        // code would report a failed login for a request that was never one.
        assert_eq!(
            query_from_request_line("GET /favicon.ico HTTP/1.1\r\n"),
            None
        );
        assert_eq!(
            query_from_request_line("GET /auth/callback? HTTP/1.1\r\n"),
            None
        );
        assert_eq!(query_from_request_line(""), None);
        assert_eq!(query_from_request_line("garbage"), None);
    }

    #[test]
    fn the_credential_does_not_land_in_the_servers_slot() {
        // A locally linked account and the server's are different accounts on
        // different machines; sharing a namespace would let one overwrite the
        // other silently.
        assert_ne!(NAMESPACE, "server");
    }
}
