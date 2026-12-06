//! Keeps credentials out of what the model reads.
//!
//! A tool result goes back to the model, is written to the session log and may
//! be spilled to `~/.blazer/tmp`. On 2026-10-03 an agent asked where a missing
//! API key goes, ran `cat ~/.blazer/auth.json`, and every key in the file —
//! ChatGPT's tokens among them — travelled to the model provider and into the
//! logs. Nothing stopped it, and nothing can be trusted to: a model will read
//! what it is curious about.
//!
//! So this works from the other end. It collects the secrets Blazer knows about
//! (the credential store, inline keys in the config files, key-looking
//! environment variables) and replaces any of their VALUES in a tool result
//! before the model sees it, however it got there: `cat`, `grep`, a script, a
//! file read. The guardrails additionally refuse to open the credential file at
//! all (`guardrails.rs`); this is the backstop for everything they cannot name.

use serde_json::Value;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Shorter strings are words ("api_key", "tui"), not credentials, and redacting
/// them would mangle ordinary output.
const MIN_SECRET_LEN: usize = 12;
/// What stands where a credential was. Public because the tool result path
/// masks with the same words, so two holes never read as two different things.
pub const MASK: &str = "[credencial oculta]";

fn looks_like_a_secret(value: &str) -> bool {
    value.len() >= MIN_SECRET_LEN && !value.chars().any(char::is_whitespace)
}

/// Every string in the credential store. All of them are credentials (keys,
/// OAuth tokens, account ids), so no field is filtered by name.
pub(crate) fn secrets_from_auth_json(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(s) if looks_like_a_secret(s) => out.push(s.clone()),
            Value::Array(items) => items.iter().for_each(|v| walk(v, out)),
            Value::Object(map) => map.values().for_each(|v| walk(v, out)),
            _ => {}
        }
    }
    walk(value, &mut out);
    out
}

fn name_suggests_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    ["key", "token", "secret", "password", "passwd", "credential"]
        .iter()
        .any(|word| name.contains(word))
}

/// Strings under keys that look like credentials, in a config file that mostly
/// holds ordinary settings (`providers.json`).
pub(crate) fn secrets_from_named_json(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(value: &Value, named: bool, out: &mut Vec<String>) {
        match value {
            Value::String(s) if named && looks_like_a_secret(s) => out.push(s.clone()),
            Value::Array(items) => items.iter().for_each(|v| walk(v, named, out)),
            Value::Object(map) => {
                for (key, v) in map {
                    walk(v, name_suggests_secret(key), out);
                }
            }
            _ => {}
        }
    }
    walk(value, false, &mut out);
    out
}

/// `api_key = "…"`-style lines in a TOML file (`client.toml`).
pub(crate) fn secrets_from_config_text(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once('=')?;
            if !name_suggests_secret(name.trim()) {
                return None;
            }
            let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
            looks_like_a_secret(value).then(|| value.to_string())
        })
        .collect()
}

/// Environment variables whose names say they hold a credential.
pub(crate) fn secrets_from_env(vars: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    vars.into_iter()
        .filter(|(name, value)| {
            name_suggests_secret(name) && value.len() >= 16 && looks_like_a_secret(value)
        })
        .map(|(_, value)| value)
        .collect()
}

/// Replace every known secret in `text`. Longest first, so a secret that
/// contains another is masked whole.
pub(crate) fn redact_with<'a>(text: &'a str, secrets: &[String]) -> Cow<'a, str> {
    let mut hits: Vec<&String> = secrets
        .iter()
        .filter(|s| text.contains(s.as_str()))
        .collect();
    if hits.is_empty() {
        return Cow::Borrowed(text);
    }
    hits.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let mut out = text.to_string();
    for secret in hits {
        out = out.replace(secret.as_str(), MASK);
    }
    Cow::Owned(out)
}

fn load_secrets() -> Vec<String> {
    let mut secrets = Vec::new();
    let read_json = |path: PathBuf| {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    };
    if let Some(auth) = blazer_common::auth::auth_store_path().and_then(read_json) {
        secrets.extend(secrets_from_auth_json(&auth));
    }
    if let Some(providers) = blazer_common::llm::writable_providers_path().and_then(read_json) {
        secrets.extend(secrets_from_named_json(&providers));
    }
    let blazer_dir = crate::blazer_dir();
    // `client.toml` can carry an inline key; every `*.env` in the folder
    // (`blazer.env`, a leftover `codex.env`) is a list of NAME=value, and
    // `KEY=value` lines read the same way as TOML ones.
    if let Ok(text) = std::fs::read_to_string(blazer_dir.join("client.toml")) {
        secrets.extend(secrets_from_config_text(&text));
    }
    if let Ok(entries) = std::fs::read_dir(&blazer_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("env") {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    secrets.extend(secrets_from_config_text(&text));
                }
            }
        }
    }
    secrets.extend(secrets_from_env(std::env::vars()));
    secrets.sort();
    secrets.dedup();
    secrets
}

static CACHE: Mutex<Option<(Instant, Arc<Vec<String>>)>> = Mutex::new(None);

/// The current secrets, re-read at most every few seconds: a key added while
/// Blazer runs is covered almost at once, and a tool call does not pay for
/// parsing four files.
fn current_secrets() -> Arc<Vec<String>> {
    const TTL: Duration = Duration::from_secs(5);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, secrets)) = cache.as_ref() {
        if at.elapsed() < TTL {
            return secrets.clone();
        }
    }
    let secrets = Arc::new(load_secrets());
    *cache = Some((Instant::now(), secrets.clone()));
    secrets
}

/// Mask any known credential in `text`.
pub(crate) fn redact(text: &str) -> Cow<'_, str> {
    redact_with(text, &current_secrets())
}

/// What a credential looks like when Blazer has never seen it: the shapes
/// providers print in their own documentation.
///
/// This is the other half of the guard. `redact` masks values Blazer already
/// knows; it cannot mask a key somebody pastes into a chat for the first time,
/// which is exactly what the configuration designer's panel is for (lote 40).
/// So these patterns are shape-based on purpose: a token that is a credential
/// by how it is built, not by having been stored.
const SHAPES: &[&str] = &[
    // Provider prefixes, the ones that are unmistakable: `sk-…` (OpenAI,
    // Anthropic, Mistral, DeepSeek), `fal-…`, GitHub, Slack, AWS, Google,
    // Hugging Face, Groq, NVIDIA.
    //
    // Twenty characters after the prefix, not eight: these patterns now run over
    // every tool result, not only over a panel where a key is typed, and a
    // short tail is a word — `sk-primary-button` in a stylesheet, `rk-header`
    // in some config. A real key (`sk-or-v1-…`, `sk-proj-…`) is far longer.
    r"\b(?:sk|pk|rk|fal|hf|gsk|nvapi|xox[abposr])-[A-Za-z0-9_-]{20,}",
    r"\bgithub_pat_[A-Za-z0-9_]{20,}",
    r"\b(?:ghp|gho|ghs|ghu)_[A-Za-z0-9]{20,}",
    r"\bAKIA[0-9A-Z]{16}\b",
    r"\bAIza[0-9A-Za-z_-]{20,}",
    // `Bearer …`: the word stays, the token does not.
    r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{12,}",
];

/// Replace every value in `text` that looks like a credential, whether or not
/// Blazer has ever seen it, and answer how many holes were made.
///
/// `hole` is what stands in its place: the caller decides what the person
/// reads, because a notice about a removed key is a sentence in their language
/// and this module speaks none. The hole must not look like a credential —
/// `[clave quitada]` does not, which is why nothing is counted twice.
pub fn redact_key_shapes(text: &str, hole: &str) -> (String, usize) {
    use std::sync::OnceLock;
    static COMPILED: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    let patterns = COMPILED.get_or_init(|| {
        SHAPES
            .iter()
            .filter_map(|pattern| regex::Regex::new(pattern).ok())
            .collect()
    });
    let mut out = text.to_string();
    for pattern in patterns {
        out = pattern.replace_all(&out, hole).to_string();
    }
    let holes = if hole.is_empty() {
        0
    } else {
        out.matches(hole).count()
    };
    (out, holes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "sk-live-1234567890abcdef";

    #[test]
    fn a_known_secret_is_masked_wherever_it_appears() {
        let text = format!("curl -H 'Authorization: Bearer {KEY}' x\nand again {KEY}");
        let out = redact_with(&text, &[KEY.to_string()]);
        assert!(!out.contains(KEY), "{out}");
        assert_eq!(out.matches(MASK).count(), 2);
        assert!(
            out.contains("curl -H"),
            "everything around it survives: {out}"
        );
    }

    #[test]
    fn text_without_secrets_comes_back_untouched_and_uncopied() {
        let out = redact_with("nothing to hide", &[KEY.to_string()]);
        assert!(matches!(out, Cow::Borrowed(_)));
    }

    #[test]
    fn a_secret_that_contains_another_is_masked_whole() {
        let long = format!("{KEY}-extended-part");
        let text = format!("token={long}");
        let out = redact_with(&text, &[KEY.to_string(), long.clone()]);
        assert_eq!(out, format!("token={MASK}"));
    }

    #[test]
    fn the_credential_store_yields_every_long_string_and_nothing_else() {
        let store = json!({"namespaces": {"tui": {
            "primalabs": {"type": "api_key", "key": "prima-secret-abcdef123"},
            "chatgpt": {"type": "oauth_tokens", "access": "eyJhbGciOiJSUzI1NiJ9.payload.sig", "refresh": "refresh-token-value-0000", "expires": 1790957932}
        }}});
        let found = secrets_from_auth_json(&store);
        assert_eq!(found.len(), 4, "{found:?}");
        assert!(found.iter().all(|s| s.len() >= MIN_SECRET_LEN));
        assert!(!found.iter().any(|s| s == "api_key" || s == "primalabs"));
    }

    #[test]
    fn a_settings_file_only_gives_up_values_under_credential_names() {
        let providers = json!({"p": {"base_url": "https://api.example.com/v1/chat", "api_key": "inline-key-0123456789", "label": "A fairly long label here"}});
        assert_eq!(
            secrets_from_named_json(&providers),
            vec!["inline-key-0123456789".to_string()]
        );
    }

    #[test]
    fn a_toml_key_line_is_found() {
        let toml = "model = \"mimo-v2.6-pro\"\napi_key = \"inline-toml-key-0123456\"\nserver_token = 'tok-abcdefghijkl'\n";
        let found = secrets_from_config_text(toml);
        assert_eq!(
            found,
            vec![
                "inline-toml-key-0123456".to_string(),
                "tok-abcdefghijkl".to_string()
            ]
        );
    }

    #[test]
    fn a_dotenv_file_reads_like_a_config_file() {
        let env = "# Exa\nEXA_API_KEY=0123456789abcdef0123\nDEBUG=true\nexport OTHER_TOKEN=\"quoted-token-value-1\"\n";
        let found = secrets_from_config_text(env);
        assert!(
            found.contains(&"0123456789abcdef0123".to_string()),
            "{found:?}"
        );
        assert!(!found.iter().any(|s| s == "true"));
    }

    #[test]
    fn only_credential_looking_environment_variables_count() {
        let vars = vec![
            (
                "PATH".to_string(),
                "/usr/bin:/bin:/usr/local/bin:/home/x/.cargo/bin".to_string(),
            ),
            ("FAL_KEY".to_string(), "fal-0123456789abcdef".to_string()),
            ("OPENROUTER_API_KEY".to_string(), "short".to_string()),
            (
                "GITHUB_TOKEN".to_string(),
                "ghp_0123456789abcdefghij".to_string(),
            ),
        ];
        let found = secrets_from_env(vars);
        assert_eq!(
            found,
            vec![
                "fal-0123456789abcdef".to_string(),
                "ghp_0123456789abcdefghij".to_string()
            ]
        );
    }

    /// Lote 40: a key the person pastes into the chat for the first time is not
    /// in any store yet, so the known-secret list cannot mask it. Its shape has
    /// to be enough — and the words around it must survive, or the model reads a
    /// message that makes no sense.
    #[test]
    fn a_key_that_was_never_stored_is_found_by_its_shape() {
        let pasted = "añádeme mistral con esta clave sk-proj-Ab3dEf9hIj2kLm4n";
        let (clean, holes) = redact_key_shapes(pasted, "[clave quitada]");
        assert!(!clean.contains("sk-proj-Ab3dEf9hIj2kLm4n"), "{clean}");
        assert_eq!(holes, 1, "{clean}");
        assert!(
            clean.starts_with("añádeme mistral con esta clave"),
            "the words around the key stay: {clean}"
        );
        assert_eq!(clean.matches("[clave quitada]").count(), 1);
    }

    /// Every shape the patterns claim, and an ordinary sentence that must not be
    /// touched: over-redacting a chat is its own bug.
    #[test]
    fn the_shapes_are_the_credentials_and_nothing_else() {
        for (dirty, token) in [
            ("usa fal-0123456789abcdef0123", "fal-0123456789abcdef0123"),
            ("token ghp_0123456789abcdefghijkl", "ghp_0123456789abcdefghijkl"),
            ("AKIAIOSFODNN7EXAMPLE aquí", "AKIAIOSFODNN7EXAMPLE"),
            ("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9", "eyJhbGciOiJIUzI1NiJ9"),
            ("clave AIzaSyD-1234567890abcdefghij", "AIzaSyD-1234567890abcdefghij"),
        ] {
            let (clean, holes) = redact_key_shapes(dirty, "[clave quitada]");
            assert!(!clean.contains(token), "{dirty} → {clean}");
            assert_eq!(holes, 1, "{dirty} → {clean}");
        }

        let ordinary = "el modelo mistral-large-latest cuesta 2 $ y el id es lmstudio-casa";
        let (clean, holes) = redact_key_shapes(ordinary, "[clave quitada]");
        assert_eq!(clean, ordinary, "an ordinary sentence is not a credential");
        assert_eq!(holes, 0);

        // These patterns now run over every tool result, so a word that only
        // starts like a key must survive: a stylesheet read by the agent is not
        // a place to leave `[credencial oculta]` in.
        let css = ".sk-primary-button { color: red } .sk-header { color: blue }";
        let (clean, holes) = redact_key_shapes(css, "[credencial oculta]");
        assert_eq!(clean, css, "a short tail is a word, not a key");
        assert_eq!(holes, 0);
    }

    /// The hole the caller chose is what stands in the place of the key, and a
    /// message with two keys says so twice: the person has to see both.
    #[test]
    fn two_keys_make_two_holes_and_the_notice_is_the_callers() {
        let (clean, holes) = redact_key_shapes(
            "sk-live-1234567890abcdef y también sk-test-abcdef1234567890",
            "[clave quitada: ponla en el campo de la clave]",
        );
        assert_eq!(holes, 2, "{clean}");
        assert!(!clean.contains("sk-live"), "{clean}");
        assert!(!clean.contains("sk-test"), "{clean}");
        assert_eq!(
            clean.matches("[clave quitada: ponla en el campo de la clave]").count(),
            2
        );
    }

    /// The whole chain on the real executor: a command that prints a credential
    /// held in the environment must not hand it to the model.
    #[tokio::test]
    async fn a_command_that_prints_a_credential_gets_it_masked() {
        // A name no other test uses, so setting it cannot race.
        std::env::set_var("BLAZER_SECRETS_TEST_API_KEY", "env-credential-value-9f3a1c");
        // The cache may have been filled a moment ago without it.
        *CACHE.lock().unwrap() = None;
        // The variable is spelled the way each shell reads it: `$NAME` in a
        // POSIX shell, `$env:NAME` in PowerShell (which prints nothing for the
        // bare form and made this test red on the Windows run).
        let command = if cfg!(windows) {
            r#"echo "key is $env:BLAZER_SECRETS_TEST_API_KEY""#
        } else {
            r#"echo "key is $BLAZER_SECRETS_TEST_API_KEY""#
        };
        let executor = crate::tools::ToolExecutor::new();
        let result = executor
            .execute(
                blazer_common::tools::ToolType::Bash,
                json!({ "command": command }),
            )
            .await
            .expect("the command runs");
        std::env::remove_var("BLAZER_SECRETS_TEST_API_KEY");
        assert!(
            !result.output.contains("env-credential-value-9f3a1c"),
            "{}",
            result.output
        );
        assert!(result.output.contains(MASK), "{}", result.output);
    }

    /// 06-12 19:00: the model printed a notebook cell to "see the
    /// configuration" and the person's own OpenRouter key came out in the
    /// reply, in the session log and in the tool output. Blazer had never seen
    /// that key: it is in their notebook, not in the credential store. It is
    /// caught by its shape now, wherever a tool brings it in from.
    #[tokio::test]
    async fn a_key_that_only_lives_in_the_persons_file_is_masked_too() {
        let key = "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";
        let dir = tempfile::tempdir().unwrap();
        let notebook = dir.path().join("ejercicio.ipynb");
        std::fs::write(&notebook, format!("CLAVE = \"{key}\"\n")).unwrap();

        let executor = crate::tools::ToolExecutor::new();
        let result = executor
            .execute(
                blazer_common::tools::ToolType::ReadFile,
                json!({ "path": notebook.to_str().unwrap() }),
            )
            .await
            .expect("the file is read");
        assert!(
            !result.output.contains(key),
            "the key must not reach the model: {}",
            result.output
        );
        assert!(result.output.contains(MASK), "{}", result.output);
        // And what was around it is still readable.
        assert!(result.output.contains("CLAVE"), "{}", result.output);
    }
}
