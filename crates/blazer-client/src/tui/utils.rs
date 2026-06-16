use crate::tui::messages::{display_width, truncate_display_text};

/// ASCII logo rendered during the startup splash
pub const BLAZER_LOGO: &[&str] = &[
    " ██████╗ ██╗      █████╗ ███████╗███████╗██████╗ ",
    " ██╔══██╗██║     ██╔══██╗╚══███╔╝██╔════╝██╔══██╗",
    " ██████╔╝██║     ███████║  ███╔╝ █████╗  ██████╔╝",
    " ██╔══██╗██║     ██╔══██║ ███╔╝  ██╔══╝  ██╔══██╗",
    " ██████╔╝███████╗██║  ██║███████╗███████╗██║  ██║",
    " ╚═════╝ ╚══════╝╚═╝  ╚═╝╚══════╝╚══════╝╚═╝  ╚═╝",
];

/// Frame count at which the splash animation is considered fully done.
/// SWEEP_END=38 + 12 buffer. At ~50 ms/frame → ~2500 ms total.
pub const SPLASH_DONE_FRAME: u64 = 50;

/// Characters used for the matrix rain effect
pub const RAIN_CHARS: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f', 'A', 'B', 'C',
    'D', 'E', 'F', '|', '/', '\\', '-', '+', '*', '#', '@', '!', '?', '%', '$', '░', '▒', '▓', '│',
    '═', '╠', '╣',
];

/// Available slash commands: (name, short, description)
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("clear", "c", "Limpiar el chat"),
    ("new", "n", "Crear una sesión nueva"),
    ("sessions", "ls", "Abrir selector de sesiones guardadas"),
    ("compact", "cmp", "Compactar y saltar a una nueva sesión"),
    ("mcp", "mcp", "Ver y gestionar MCP del server"),
    (
        "mode",
        "m",
        "Cambiar modo (chat / ask / edit / auto / plan)",
    ),
    ("model", "lm", "Cambiar modelo LLM en caliente"),
    ("effort", "e", "Cambiar thinking effort del modelo"),
    (
        "provider",
        "p",
        "Abrir selector de providers y configuración",
    ),
    (
        "apiformat",
        "af",
        "Cambiar formato de API (openai / anthropic)",
    ),
    ("server", "srv", "Guardar URL del server para apps remotas"),
    (
        "login",
        "login",
        "Iniciar sesión en el blazer-server y guardar el token",
    ),
    (
        "link",
        "link",
        "Vincular este proyecto a un slug remoto (sin arg: lista slugs)",
    ),
    (
        "sync",
        "sync",
        "Sincronizar sesiones: list | pull <ids|all> | push <ids|all>",
    ),
    (
        "workspace",
        "ws",
        "Listar workspaces del runner + estado, o attach: /workspace [attach <id>]",
    ),
    ("thinking", "t", "Toggle bloque de pensamiento"),
    ("attach", "att", "Adjuntar imagen del portapapeles o ruta"),
    ("paste", "clip", "Adjuntar imagen del portapapeles"),
    (
        "revert",
        "rv",
        "Restaurar archivos a un snapshot anterior y truncar mensajes",
    ),
    (
        "ask",
        "a",
        "Ask an oracle profile a question without crafting the tool call yourself",
    ),
    (
        "agents",
        "ag",
        "Gestionar agent profiles (crear / borrar / listar)",
    ),
    (
        "computer-use",
        "cu",
        "Toggle computer-use tools (screenshot, mouse, keyboard)",
    ),
    (
        "browser",
        "br",
        "Toggle browser tools (headed Chromium automation)",
    ),
    ("exa", "exa", "Configurar la API key de Exa (web search)"),
    (
        "context",
        "ctx",
        "Ver/declarar el contexto (tokens) del modelo activo",
    ),
    ("help", "h", "Mostrar comandos disponibles"),
];

/// Parse the arguments of `/ask <profile> <question...>`.
///
/// Returns `Ok((profile, question))` on success, or `Err(usage_message)` when
/// the input is missing the profile or the question.
///
/// The `raw` parameter is the full command string as received by the dispatcher
/// (e.g. `"/ask oracle_deepseek What is FOO?"`). Leading/trailing whitespace and
/// the `/ask` (or `/a`) prefix are stripped automatically.
pub fn parse_ask_command(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();

    // Strip the command token (`/ask` or `/a`) followed by whitespace or EOS.
    let rest = if let Some(r) = strip_command_token(trimmed, "/ask") {
        r
    } else if let Some(r) = strip_command_token(trimmed, "/a") {
        r
    } else {
        trimmed
    };

    if rest.is_empty() {
        return Err("usage: /ask <profile> <question>".to_string());
    }

    let mut parts = rest.splitn(2, char::is_whitespace);
    let profile = parts.next().unwrap_or("").trim();
    let question = parts.next().unwrap_or("").trim();

    if profile.is_empty() || question.is_empty() {
        return Err("usage: /ask <profile> <question>".to_string());
    }

    Ok((profile.to_string(), question.to_string()))
}

fn strip_command_token<'a>(input: &'a str, token: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(token)?;
    if rest.is_empty() {
        Some(rest)
    } else if rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// Build the natural-language message sent to the main agent when the user
/// invokes `/ask`. The agent is expected to forward this to the `sub_agent`
/// tool with the given `profile`.
pub fn build_ask_message(profile: &str, question: &str) -> String {
    format!(
        "[oracle request — invoke this via the sub_agent tool]\n\
         profile: {}\n\
         task: {}\n\n\
         After the oracle responds, summarize its answer for me concisely.",
        profile, question
    )
}

pub const DEFAULT_MAX_CONTEXT_TOKENS: usize = 16_384;
pub const READ_ONLY_TOOL_PREVIEW_LINES: usize = 32;
pub const GENERIC_TOOL_PREVIEW_LINES: usize = 8;
pub const COMPACTION_RESPONSE_MAX_TOKENS: u32 = 1_800;

pub fn resolve_command_token(token: &str) -> Option<&'static str> {
    let token = token.trim();
    if !token.starts_with('/') {
        return None;
    }

    let command = &token[1..];
    if command.is_empty() {
        return None;
    }

    COMMANDS.iter().find_map(|(name, short, _)| {
        if command == *name || command == *short {
            Some(*name)
        } else {
            None
        }
    })
}

pub fn slash_menu_query(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }

    let rest = &trimmed[1..];
    if rest.chars().any(char::is_whitespace) {
        return None;
    }

    Some(rest)
}

pub fn normalize_inline_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn truncate_inline(value: &str, max_chars: usize) -> String {
    let normalized = normalize_inline_text(value);
    if display_width(&normalized) <= max_chars {
        return normalized;
    }
    truncate_display_text(&normalized, max_chars)
}

pub fn humanize_age(rfc3339: &str) -> String {
    let Ok(dt) = chrono::DateTime::parse_from_rfc3339(rfc3339) else {
        return "desconocido".to_string();
    };
    let now = chrono::Utc::now();
    let diff = now.signed_duration_since(dt.with_timezone(&chrono::Utc));

    if diff.num_seconds() < 60 {
        "ahora mismo".to_string()
    } else if diff.num_minutes() < 60 {
        format!("hace {} min", diff.num_minutes())
    } else if diff.num_hours() < 24 {
        format!("hace {} h", diff.num_hours())
    } else {
        format!("hace {} d", diff.num_days())
    }
}

pub fn provider_kind_label(value: &str) -> &'static str {
    match value.trim().to_lowercase().as_str() {
        "llamacpp" => "llama.cpp",
        "lmstudio" => "LM Studio",
        "ollama" => "Ollama",
        "openai_compat" => "OpenAI-compatible",
        "anthropic_compat" => "Anthropic-compatible",
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        "minimax" => "MiniMax",
        _ => "Provider",
    }
}

pub fn metadata_fallback_session_title(first_user: &str) -> String {
    let normalized = normalize_inline_text(first_user).to_lowercase();
    for greeting in [
        "hola",
        "hello",
        "hi",
        "buenas",
        "buenos dias",
        "buenas tardes",
        "buenas noches",
    ] {
        if normalized == greeting || normalized.starts_with(&format!("{} ", greeting)) {
            return "Saludo amistoso".to_string();
        }
    }
    if normalized.starts_with("que es ")
        || normalized.starts_with("qué es ")
        || normalized.starts_with("what is ")
    {
        return "Consulta conceptual".to_string();
    }
    truncate_inline(first_user, 48)
}

pub fn metadata_needs_refresh(
    session_name: &str,
    session_preview: Option<&str>,
    first_user: &str,
) -> bool {
    let normalized_name = normalize_inline_text(session_name).to_lowercase();
    let raw_title = normalize_inline_text(&truncate_inline(first_user, 60)).to_lowercase();
    let title_is_valid = blazer_core::sanitize_session_title(session_name).is_some();
    let preview_is_valid = session_preview
        .and_then(blazer_core::sanitize_session_preview)
        .is_some();
    normalized_name.is_empty()
        || !title_is_valid
        || normalized_name == "new conversation"
        || normalized_name == "nueva conversación"
        || normalized_name == "nuevo chat"
        || normalized_name == "blazer session"
        || normalized_name.starts_with("blazer session ")
        || normalized_name == raw_title
        || !preview_is_valid
}

/// Extract `<TAG>…</TAG>` content, tolerant of the sloppiness a local model
/// (e.g. qwen) emits: any case (`<title>`, `<Title>`), inner whitespace
/// (`< TITLE >`), and leaked reasoning before the real tag. Matches on a
/// lowercased view but returns the slice from the original. Mirrors the
/// server-side parser in blazer-server (kept in sync).
pub fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let tag_lower = tag.to_lowercase();
    let lower = raw.to_lowercase();
    let bytes = lower.as_bytes();

    let find_tag = |from: usize, closing: bool| -> Option<(usize, usize)> {
        let mut i = from;
        while let Some(rel) = lower[i..].find('<') {
            let lt = i + rel;
            let mut j = lt + 1;
            let mut saw_slash = false;
            while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'/' {
                saw_slash = true;
                j += 1;
                while j < bytes.len() && (bytes[j] as char).is_whitespace() {
                    j += 1;
                }
            }
            if saw_slash == closing && lower[j..].starts_with(&tag_lower) {
                let mut k = j + tag_lower.len();
                while k < bytes.len() && (bytes[k] as char).is_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'>' {
                    return Some((lt, k + 1));
                }
            }
            i = lt + 1;
        }
        None
    };

    let (_open_lt, open_end) = find_tag(0, false)?;
    let (close_lt, _close_end) = find_tag(open_end, true)?;
    let content = normalize_inline_text(&raw[open_end..close_lt]);
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}

/// Parsed form of the `/exa` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum ExaCommand {
    Set(String),
    Clear,
    Status,
}

/// Parse `/exa [<key> | clear]`. No argument → `Status`.
pub fn parse_exa_command(cmd: &str) -> ExaCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => ExaCommand::Status,
        Some("clear") | Some("--clear") => ExaCommand::Clear,
        Some(key) => ExaCommand::Set(key.to_string()),
    }
}

/// Parsed form of the `/login` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum LoginCommand {
    /// `(username, password)` — both present.
    Credentials(String, String),
    /// Missing username or password → show usage.
    Usage,
}

/// Parse `/login <username> <password...>`. The password is the remainder of the
/// line (after the first space following the username) so it may contain spaces.
/// No username or no password → `Usage`.
pub fn parse_login_command(cmd: &str) -> LoginCommand {
    let rest = cmd.trim();
    // Strip the `/login` token plus the following whitespace.
    let rest = rest
        .strip_prefix("/login")
        .map(str::trim_start)
        .unwrap_or(rest);
    let mut it = rest.splitn(2, char::is_whitespace);
    let user = it.next().unwrap_or("").trim();
    let pass = it.next().unwrap_or("").trim();
    if user.is_empty() || pass.is_empty() {
        LoginCommand::Usage
    } else {
        LoginCommand::Credentials(user.to_string(), pass.to_string())
    }
}

/// Mask a secret for display: only the last 4 characters survive.
pub fn mask_secret(key: &str) -> String {
    let key = key.trim();
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 4 {
        return "…".repeat(chars.len().max(1));
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("…{}", tail)
}

/// In server mode, ESC must send StopGeneration over the WS so the server aborts
/// the turn (the local HostMessage::Cancel only stops a local agent, which is not
/// what generates in server mode). Pure — unit-tested.
pub fn esc_should_send_ws_stop(connection_mode: &str, is_running: bool) -> bool {
    connection_mode == "server" && is_running
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContextCommand {
    Set(u32),
    Clear,
    Status,
    Invalid,
}

/// Parse `/context [<N> | clear]` (alias `/ctx`). No arg → Status. N must be > 0.
pub fn parse_context_command(cmd: &str) -> ContextCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => ContextCommand::Status,
        Some("clear") => ContextCommand::Clear,
        Some(n) => match n.parse::<u32>() {
            Ok(v) if v > 0 => ContextCommand::Set(v),
            _ => ContextCommand::Invalid,
        },
    }
}

#[cfg(test)]
mod ask_command_tests {
    use super::{build_ask_message, parse_ask_command};

    #[test]
    fn parses_profile_and_multiword_question() {
        let (profile, question) = parse_ask_command("/ask foo bar baz").expect("should parse");
        assert_eq!(profile, "foo");
        assert_eq!(question, "bar baz");
    }

    #[test]
    fn parses_with_short_alias_and_real_world_question() {
        let (profile, question) =
            parse_ask_command("/a oracle_deepseek What's the best way to detect concurrency bugs?")
                .expect("should parse");
        assert_eq!(profile, "oracle_deepseek");
        assert_eq!(question, "What's the best way to detect concurrency bugs?");
    }

    #[test]
    fn missing_question_returns_usage_error() {
        let err = parse_ask_command("/ask foo").expect_err("should error");
        assert!(err.contains("usage:"), "expected usage hint, got: {}", err);
    }

    #[test]
    fn missing_all_args_returns_usage_error() {
        let err = parse_ask_command("/ask").expect_err("should error");
        assert!(err.contains("usage:"), "expected usage hint, got: {}", err);
    }

    #[test]
    fn build_message_uses_expected_template() {
        let msg = build_ask_message("oracle_deepseek", "Why is the sky blue?");
        assert!(msg.starts_with("[oracle request"));
        assert!(msg.contains("profile: oracle_deepseek"));
        assert!(msg.contains("task: Why is the sky blue?"));
        assert!(msg.contains("summarize"));
    }
}

#[cfg(test)]
mod exa_command_tests {
    use super::*;

    #[test]
    fn parse_exa_set() {
        assert!(
            matches!(parse_exa_command("/exa exa-abc123"), ExaCommand::Set(k) if k == "exa-abc123")
        );
    }

    #[test]
    fn parse_exa_status_when_no_arg() {
        assert!(matches!(parse_exa_command("/exa"), ExaCommand::Status));
    }

    #[test]
    fn parse_exa_clear() {
        assert!(matches!(parse_exa_command("/exa clear"), ExaCommand::Clear));
    }

    #[test]
    fn mask_secret_shows_last_four() {
        assert_eq!(mask_secret("exa-abcd1234"), "…1234");
    }

    #[test]
    fn mask_secret_short_key_fully_masked() {
        assert_eq!(mask_secret("ab"), "……");
    }
}

#[cfg(test)]
mod login_command_tests {
    use super::{parse_login_command, LoginCommand};

    #[test]
    fn parses_username_and_password() {
        assert_eq!(
            parse_login_command("/login admin hunter2"),
            LoginCommand::Credentials("admin".into(), "hunter2".into())
        );
    }

    #[test]
    fn password_may_contain_spaces() {
        assert_eq!(
            parse_login_command("/login admin correct horse battery"),
            LoginCommand::Credentials("admin".into(), "correct horse battery".into())
        );
    }

    #[test]
    fn missing_password_is_usage() {
        assert_eq!(parse_login_command("/login admin"), LoginCommand::Usage);
        assert_eq!(parse_login_command("/login"), LoginCommand::Usage);
        assert_eq!(parse_login_command("/login   "), LoginCommand::Usage);
    }
}

#[cfg(test)]
mod context_command_tests {
    use super::{parse_context_command, ContextCommand};

    #[test]
    fn parse_context_set() {
        assert!(matches!(
            parse_context_command("/context 131072"),
            ContextCommand::Set(131072)
        ));
        assert!(matches!(
            parse_context_command("/ctx 8000"),
            ContextCommand::Set(8000)
        ));
    }

    #[test]
    fn parse_context_clear() {
        assert!(matches!(
            parse_context_command("/context clear"),
            ContextCommand::Clear
        ));
    }

    #[test]
    fn parse_context_status_when_no_arg() {
        assert!(matches!(
            parse_context_command("/context"),
            ContextCommand::Status
        ));
    }

    #[test]
    fn parse_context_rejects_garbage() {
        assert!(matches!(
            parse_context_command("/context abc"),
            ContextCommand::Invalid
        ));
        assert!(matches!(
            parse_context_command("/context 0"),
            ContextCommand::Invalid
        ));
    }
}

#[cfg(test)]
mod esc_ws_stop_tests {
    use super::esc_should_send_ws_stop;

    #[test]
    fn esc_sends_ws_stop_only_in_server_mode_while_running() {
        assert!(esc_should_send_ws_stop("server", true));
        assert!(!esc_should_send_ws_stop("server", false));
        assert!(!esc_should_send_ws_stop("direct", true));
        assert!(!esc_should_send_ws_stop("offline", true));
    }
}

#[cfg(test)]
mod meta_tag_tests {
    use super::extract_meta_tag;

    #[test]
    fn tolerant_to_case_whitespace_and_reasoning() {
        assert_eq!(
            extract_meta_tag("<META><TITLE>Fix it</TITLE></META>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("<title>Fix it</title>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("<Title>Fix it</Title>", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("< TITLE >Fix it</ TITLE >", "TITLE").as_deref(),
            Some("Fix it")
        );
        assert_eq!(
            extract_meta_tag("Let me think… <META><TITLE>Real</TITLE></META>", "TITLE").as_deref(),
            Some("Real")
        );
        assert_eq!(extract_meta_tag("no tags here", "TITLE"), None);
    }
}
