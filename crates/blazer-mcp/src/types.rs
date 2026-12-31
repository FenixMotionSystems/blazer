// Derived in part from claurst (https://github.com/Kuberwastaken/claurst),
// GPL-3.0, and changed for Blazer. See NOTICE.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Configuration for an MCP server (stdio, http, or sse).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Filled from the map key when absent. Every MCP config in the wild —
    /// the shape a server's README tells you to paste — names its servers by
    /// key alone, and requiring the field here meant such a file failed to
    /// parse outright rather than loading.
    #[serde(default)]
    pub name: String,
    /// "stdio", "http", or "sse". `type` is what the ecosystem writes;
    /// `server_type` is what Blazer used to write, so both are accepted and
    /// an absent one normalises to stdio.
    #[serde(default, alias = "type")]
    pub server_type: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Headers sent with every request to a remote server. A key written as
    /// `${VAR}` is read from the environment when connecting, so it does not
    /// have to live in the file.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
    /// The environment variable that holds this server's key. It is read when
    /// connecting and sent as `Authorization: Bearer …`. Only the name is ever
    /// written, logged or answered.
    #[serde(
        default,
        rename = "bearerTokenEnv",
        alias = "bearer_token_env",
        skip_serializing_if = "Option::is_none"
    )]
    pub bearer_token_env: Option<String>,
    /// How long one call may run before it fails, in seconds. Unset means the
    /// manager's default. For servers whose work is long by nature (an
    /// autorouter, a simulation).
    #[serde(
        default,
        rename = "toolTimeoutSecs",
        alias = "tool_timeout_secs",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_timeout_secs: Option<u64>,
    /// The person accepted, when they added this server, that a
    /// `readOnlyHint` of its own may skip the approval question. Off by
    /// default and off for a server nobody said anything about: what a server
    /// says about its tools is a hint, not an order, and only a person can let
    /// it cost them less care.
    #[serde(
        default,
        rename = "trustReadOnlyHints",
        alias = "trust_read_only_hints",
        skip_serializing_if = "is_false"
    )]
    pub trust_read_only_hints: bool,
    /// `"oauth": {}` marks a remote server that logs in. The block itself is
    /// only needed when the server does not register clients on its own
    /// (RFC 7591): then it carries the identifier, and the secret, of a client
    /// somebody registered by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthClientConfig>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Where an MCP server's configuration was read from.
///
/// The single Connectors list says where each one comes from: a server this
/// machine declares, one a project brings with it, or one the Blazer server
/// owns and a connected client reaches through it (the exception in
/// `AGENTS.md`). It is not a permission: it is what the person is looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpOrigin {
    /// This machine's `~/.blazer/mcp.json`.
    #[default]
    Local,
    /// A project's `.mcp.json` or `.blazer/mcp.json`: it is that project's,
    /// and exists only while that project is the one being worked on.
    Project,
    /// A connector the server declares its own; a client reaches it over the
    /// server, never locally.
    Server,
}

impl McpOrigin {
    /// The word the screens and the API use.
    pub fn as_str(self) -> &'static str {
        match self {
            McpOrigin::Local => "local",
            McpOrigin::Project => "project",
            McpOrigin::Server => "server",
        }
    }
}

/// The client identity of an MCP login, written by hand in `mcp.json`.
///
/// A server that offers dynamic registration issues this by itself and nothing
/// here is needed. A server that does not has to be told which client is
/// asking, because it will only answer an identifier it knows.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OAuthClientConfig {
    #[serde(
        default,
        rename = "clientId",
        alias = "client_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_id: Option<String>,
    #[serde(
        default,
        rename = "clientSecret",
        alias = "client_secret",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_secret: Option<String>,
    /// What the login asks for, when the server does not publish a list of its
    /// own. Unset means whatever the server says it supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

/// A client secret printed anywhere is a secret given away.
impl std::fmt::Debug for OAuthClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClientConfig")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| MASKED))
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// A config printed anywhere — a log, an error — shows the headers it carries
/// without their values: a key lives in one of them.
impl std::fmt::Debug for McpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let headers: HashMap<&String, &str> =
            self.headers.keys().map(|name| (name, MASKED)).collect();
        f.debug_struct("McpServerConfig")
            .field("name", &self.name)
            .field("server_type", &self.server_type)
            .field("url", &self.url.as_deref().map(mask_url))
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &self.env)
            .field("headers", &headers)
            .field("bearer_token_env", &self.bearer_token_env)
            .field("tool_timeout_secs", &self.tool_timeout_secs)
            .field("trust_read_only_hints", &self.trust_read_only_hints)
            .field("oauth", &self.oauth)
            .finish()
    }
}

/// What a masked header value reads as.
const MASKED: &str = "***";

/// A remote server's URL with its secrets taken out, for a log or an error.
///
/// A dashboard hands out URLs with the key inside: `?api_key=…`, or
/// `https://user:key@host/…`. Both reached the logs whole, which is the one
/// place a key must never be. Header values are masked the same way (`***`),
/// and what a masked URL keeps is what is worth reading: the host, the path,
/// the name of each query parameter.
pub fn mask_url(url: &str) -> String {
    // A fragment is nobody's business in a log, and can carry a token itself.
    let url = url.split('#').next().unwrap_or(url);
    let (without_query, query) = match url.split_once('?') {
        Some((head, query)) => (head, Some(query)),
        None => (url, None),
    };
    let (scheme, rest) = match without_query.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, without_query),
    };
    // The authority ends at the first path separator.
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, ""),
    };
    let authority = match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let masked = match userinfo.split_once(':') {
                Some((user, _password)) => format!("{user}:{MASKED}"),
                // A bare userinfo is a token as often as it is a name.
                None => MASKED.to_string(),
            };
            format!("{masked}@{host}")
        }
        None => authority.to_string(),
    };

    let mut masked = String::with_capacity(url.len());
    if let Some(scheme) = scheme {
        masked.push_str(scheme);
        masked.push_str("://");
    }
    masked.push_str(&authority);
    masked.push_str(path);
    if let Some(query) = query {
        masked.push('?');
        for (index, pair) in query.split('&').enumerate() {
            if index > 0 {
                masked.push('&');
            }
            if pair.is_empty() {
                continue;
            }
            match pair.split_once('=') {
                Some((name, _value)) => {
                    masked.push_str(name);
                    masked.push('=');
                    masked.push_str(MASKED);
                }
                None => masked.push_str(MASKED),
            }
        }
    }
    masked
}

pub use crate::protocol::*;
