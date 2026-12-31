//! Expansion of `${VAR}` and `${VAR:-fallback}` in server configurations.

use crate::types::McpServerConfig;

/// Replaces environment references in `input`. A variable that is not set and
/// has no fallback stays as it was written, an unclosed `${` is left alone,
/// and the text that comes out of a replacement is never scanned again.
pub fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find("${") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let body = &after_open[..close];
        let (name, fallback) = match body.split_once(":-") {
            Some((name, fallback)) => (name, Some(fallback)),
            None => (body, None),
        };
        match std::env::var(name) {
            Ok(value) => out.push_str(&value),
            Err(_) => match fallback {
                Some(default) => out.push_str(default),
                None => {
                    out.push_str("${");
                    out.push_str(body);
                    out.push('}');
                }
            },
        }
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A copy of `config` with every string expanded, and the key named by
/// `bearer_token_env` added as `Authorization` unless a header already says it.
pub fn expand_server_config(config: &McpServerConfig) -> McpServerConfig {
    let mut expanded = config.clone();
    expanded.command = config.command.as_deref().map(expand_env_vars);
    expanded.args = config.args.iter().map(|arg| expand_env_vars(arg)).collect();
    expanded.env = config
        .env
        .iter()
        .map(|(name, value)| (name.clone(), expand_env_vars(value)))
        .collect();
    expanded.headers = config
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), expand_env_vars(value)))
        .collect();
    expanded.url = config.url.as_deref().map(expand_env_vars);
    if let Some(variable) = &config.bearer_token_env {
        if let Ok(key) = std::env::var(variable) {
            let already_written = expanded
                .headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("authorization"));
            if !already_written {
                expanded
                    .headers
                    .insert("Authorization".to_owned(), format!("Bearer {key}"));
            }
        }
    }
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config() -> McpServerConfig {
        McpServerConfig {
            name: "test".into(),
            command: None,
            args: vec![],
            env: HashMap::new(),
            headers: HashMap::new(),
            bearer_token_env: None,
            url: None,
            server_type: "stdio".into(),
            tool_timeout_secs: None,
            trust_read_only_hints: false,
            oauth: None,
        }
    }

    #[test]
    fn text_without_variables_is_returned_as_is() {
        assert_eq!(expand_env_vars("hello world"), "hello world");
    }

    #[test]
    fn a_known_variable_is_replaced() {
        std::env::set_var("BLAZER_MCP_EXPAND_KNOWN", "rustacean");
        let out = expand_env_vars("hello ${BLAZER_MCP_EXPAND_KNOWN}!");
        assert_eq!(out, "hello rustacean!");
        std::env::remove_var("BLAZER_MCP_EXPAND_KNOWN");
    }

    #[test]
    fn the_fallback_is_used_when_the_variable_is_missing() {
        std::env::remove_var("BLAZER_MCP_EXPAND_MISSING_WITH_FALLBACK");
        let out = expand_env_vars("val=${BLAZER_MCP_EXPAND_MISSING_WITH_FALLBACK:-fallback}");
        assert_eq!(out, "val=fallback");
    }

    #[test]
    fn a_missing_variable_without_fallback_is_kept() {
        std::env::remove_var("BLAZER_MCP_EXPAND_MISSING_ALONE");
        let out = expand_env_vars("${BLAZER_MCP_EXPAND_MISSING_ALONE}");
        assert_eq!(out, "${BLAZER_MCP_EXPAND_MISSING_ALONE}");
    }

    #[test]
    fn several_variables_are_replaced_in_one_string() {
        std::env::set_var("BLAZER_MCP_EXPAND_FIRST", "foo");
        std::env::set_var("BLAZER_MCP_EXPAND_SECOND", "bar");
        let out = expand_env_vars("${BLAZER_MCP_EXPAND_FIRST}/${BLAZER_MCP_EXPAND_SECOND}");
        assert_eq!(out, "foo/bar");
        std::env::remove_var("BLAZER_MCP_EXPAND_FIRST");
        std::env::remove_var("BLAZER_MCP_EXPAND_SECOND");
    }

    #[test]
    fn a_replacement_that_looks_like_a_variable_is_not_expanded_again() {
        std::env::set_var("BLAZER_MCP_EXPAND_INNER", "inner-value");
        std::env::set_var("BLAZER_MCP_EXPAND_OUTER", "${BLAZER_MCP_EXPAND_INNER}");
        let out = expand_env_vars("${BLAZER_MCP_EXPAND_OUTER}");
        assert_eq!(out, "${BLAZER_MCP_EXPAND_INNER}");
        std::env::remove_var("BLAZER_MCP_EXPAND_INNER");
        std::env::remove_var("BLAZER_MCP_EXPAND_OUTER");
    }

    #[test]
    fn an_unclosed_brace_leaves_the_rest_alone() {
        std::env::set_var("BLAZER_MCP_EXPAND_BEFORE", "ok");
        let out = expand_env_vars("${BLAZER_MCP_EXPAND_BEFORE} ${UNFINISHED");
        assert_eq!(out, "ok ${UNFINISHED");
        std::env::remove_var("BLAZER_MCP_EXPAND_BEFORE");
    }

    #[test]
    fn expanding_a_config_reaches_command_args_env_headers_and_url() {
        std::env::set_var("BLAZER_MCP_EXPAND_HOME", "/home/user");
        let mut cfg = config();
        cfg.command = Some("${BLAZER_MCP_EXPAND_HOME}/bin/server".into());
        cfg.args = vec!["--root".into(), "${BLAZER_MCP_EXPAND_HOME}".into()];
        cfg.env
            .insert("PATH".into(), "${BLAZER_MCP_EXPAND_HOME}/bin".into());
        cfg.headers
            .insert("X-Root".into(), "${BLAZER_MCP_EXPAND_HOME}".into());
        cfg.url = Some("http://localhost/${BLAZER_MCP_EXPAND_HOME}".into());
        let expanded = expand_server_config(&cfg);
        assert_eq!(expanded.command.as_deref(), Some("/home/user/bin/server"));
        assert_eq!(expanded.args[1], "/home/user");
        assert_eq!(
            expanded.env.get("PATH").map(String::as_str),
            Some("/home/user/bin")
        );
        assert_eq!(
            expanded.headers.get("X-Root").map(String::as_str),
            Some("/home/user")
        );
        assert_eq!(
            expanded.url.as_deref(),
            Some("http://localhost//home/user")
        );
        std::env::remove_var("BLAZER_MCP_EXPAND_HOME");
    }

    #[test]
    fn the_key_variable_becomes_the_authorization_header_once() {
        std::env::set_var("BLAZER_MCP_EXPAND_TOKEN", "tok");
        let mut cfg = config();
        cfg.bearer_token_env = Some("BLAZER_MCP_EXPAND_TOKEN".into());
        let expanded = expand_server_config(&cfg);
        assert_eq!(
            expanded.headers.get("Authorization").map(String::as_str),
            Some("Bearer tok")
        );
        // A header written by hand wins.
        cfg.headers
            .insert("authorization".into(), "Bearer written".into());
        let kept = expand_server_config(&cfg);
        assert_eq!(
            kept.headers.get("authorization").map(String::as_str),
            Some("Bearer written")
        );
        assert_eq!(kept.headers.len(), 1);
        std::env::remove_var("BLAZER_MCP_EXPAND_TOKEN");
    }
}
