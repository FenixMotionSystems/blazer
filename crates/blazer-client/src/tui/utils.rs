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

/// Available slash commands: (name, short, description FTL key).
/// The third field is a Fluent key resolved at render time via `tr!`.
pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("clear", "c", "cmddesc-clear"),
    ("new", "n", "cmddesc-new"),
    ("sessions", "ls", "cmddesc-sessions"),
    ("rename", "rn", "cmddesc-rename"),
    ("compact", "cmp", "cmddesc-compact"),
    ("mcp", "mcp", "cmddesc-mcp"),
    ("mode", "m", "cmddesc-mode"),
    ("model", "lm", "cmddesc-model"),
    ("models", "mods", "cmddesc-models"),
    ("generation", "gen", "cmddesc-generation"),
    ("effort", "e", "cmddesc-effort"),
    ("provider", "p", "cmddesc-provider"),
    ("search", "s", "cmddesc-search"),
    ("apiformat", "af", "cmddesc-apiformat"),
    ("server", "srv", "cmddesc-server"),
    ("login", "login", "cmddesc-login"),
    ("link", "link", "cmddesc-link"),
    ("sync", "sync", "cmddesc-sync"),
    ("workspace", "ws", "cmddesc-workspace"),
    ("thinking", "t", "cmddesc-thinking"),
    ("attach", "att", "cmddesc-attach"),
    ("revert", "rv", "cmddesc-revert"),
    ("ask", "a", "cmddesc-ask"),
    ("goal", "g", "cmddesc-goal"),
    ("extras", "ext", "cmddesc-extras"),
    ("conectores", "conectores", "cmddesc-extras"),
    ("connectors", "connectors", "cmddesc-extras"),
    ("permisos", "perm", "cmddesc-permissions"),
    ("permissions", "permissions", "cmddesc-permissions"),
    ("agents", "ag", "cmddesc-agents"),
    ("computer-use", "cu", "cmddesc-computer-use"),
    ("browser", "br", "cmddesc-browser"),
    ("exa", "exa", "cmddesc-exa"),
    ("context", "ctx", "cmddesc-context"),
    ("usage", "uso", "cmddesc-usage"),
    ("status", "st", "cmddesc-status"),
    ("recap", "rc", "cmddesc-recap"),
    ("cost", "spend", "cmddesc-cost"),
    ("todo", "todos", "cmddesc-todo"),
    ("skill", "skills", "cmddesc-skill"),
    ("probe", "pb", "cmddesc-probe"),
    ("key", "k", "cmddesc-key"),
    ("maxoutput", "mo", "cmddesc-maxoutput"),
    ("skills", "sk", "cmddesc-skills"),
    ("theme", "th", "cmddesc-theme"),
    ("lang", "language", "cmddesc-lang"),
    ("matrix", "mx", "cmddesc-matrix"),
    ("help", "h", "cmddesc-help"),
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

/// Parses `/goal <objetivo>` / `/g <objetivo>`. Unlike `/ask`, there's only
/// one free-text argument — no leading profile token to split off.
pub fn parse_goal_command(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let rest = if let Some(r) = strip_command_token(trimmed, "/goal") {
        r
    } else if let Some(r) = strip_command_token(trimmed, "/g") {
        r
    } else {
        trimmed
    };
    let objective = rest.trim();
    if objective.is_empty() {
        return Err("usage: /goal <objetivo>".to_string());
    }
    Ok(objective.to_string())
}

/// The instruction injected as a normal user-role message when `/goal` is
/// run — NOT a system-prompt append, since the TUI rebuilds its Agent from
/// scratch on every submitted message.
pub fn build_goal_activation_message(objective: &str) -> String {
    format!(
        "[Goal Mode activation — objective: {}]\n\
        Inspect the project as needed, then propose in your next reply:\n\
        1. hard_conditions — real shell commands whose exit code 0 proves the objective is met\n\
        2. soft_criteria — free-text judgment criteria a command can't check\n\
        Wait for the user to confirm or request changes in a normal chat reply — no special syntax expected from them.\n\
        Once you judge the user has confirmed, call the activate_goal tool with the final objective, hard_conditions, and soft_criteria to actually start.",
        objective
    )
}

pub const READ_ONLY_TOOL_PREVIEW_LINES: usize = 32;
pub const GENERIC_TOOL_PREVIEW_LINES: usize = 8;

pub fn resolve_command_token(token: &str) -> Option<&'static str> {
    let token = token.trim();
    if !token.starts_with('/') {
        return None;
    }

    let command = &token[1..];
    if command.is_empty() {
        return None;
    }

    // `/?` is a third name for help. It gets no row of its own because a row
    // carries exactly one alias, and help already spends it on `/h`.
    if command == "?" {
        return Some("help");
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
    // `open_end`/`close_lt` index into `lower`; to_lowercase() can change byte length
    // ('İ' U+0130 → "i̇"), so with multi-byte content the raw slice could land mid-char
    // and panic the TUI. Prefer the original slice when offsets align, else the
    // boundary-safe lowercased one. (Kept in sync with blazer-server::util, fixed in 649509b.)
    let content = match raw.get(open_end..close_lt) {
        Some(s) => normalize_inline_text(s),
        None => normalize_inline_text(&lower[open_end..close_lt]),
    };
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

#[derive(Debug, PartialEq, Eq)]
pub enum MaxOutputCommand {
    Set(u32),
    Clear,
    Status,
    Invalid,
}

/// Parse `/maxoutput [<N> | clear]` (alias `/mo`). No arg → Status. N must be > 0.
pub fn parse_maxoutput_command(cmd: &str) -> MaxOutputCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => MaxOutputCommand::Status,
        Some("clear") => MaxOutputCommand::Clear,
        Some(n) => match n.parse::<u32>() {
            Ok(v) if v > 0 => MaxOutputCommand::Set(v),
            _ => MaxOutputCommand::Invalid,
        },
    }
}

/// Parsed form of the `/skills` slash command.
#[derive(Debug, PartialEq, Eq)]
pub enum SkillsCommand {
    /// No argument — report the current state.
    Status,
    /// `on` / `off`.
    Set(bool),
    /// Anything else — show usage.
    Invalid,
}

/// Parse `/skills [on|off]` (alias `/sk`). No arg → Status.
///
/// Deliberately narrow: `true`/`false`/`1`/`0` are NOT accepted. This flag
/// blinds the agent to its own skills, so the word the user types has to be
/// the word the message back reports — an "off" that silently parsed a typo
/// as "on" would be the worst possible failure here.
pub fn parse_skills_command(cmd: &str) -> SkillsCommand {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    match parts.get(1).copied() {
        None => SkillsCommand::Status,
        Some(arg) => match arg.to_ascii_lowercase().as_str() {
            "on" => SkillsCommand::Set(true),
            "off" => SkillsCommand::Set(false),
            _ => SkillsCommand::Invalid,
        },
    }
}

#[cfg(test)]
mod skills_command_tests {
    use super::{parse_skills_command, SkillsCommand};

    #[test]
    fn no_argument_reports_status() {
        assert_eq!(parse_skills_command("/skills"), SkillsCommand::Status);
        assert_eq!(parse_skills_command("/sk"), SkillsCommand::Status);
        assert_eq!(parse_skills_command("  /skills   "), SkillsCommand::Status);
    }

    #[test]
    fn on_and_off_parse_case_insensitively() {
        assert_eq!(parse_skills_command("/skills on"), SkillsCommand::Set(true));
        assert_eq!(
            parse_skills_command("/skills OFF"),
            SkillsCommand::Set(false)
        );
        assert_eq!(parse_skills_command("/sk On"), SkillsCommand::Set(true));
    }

    #[test]
    fn anything_else_is_invalid_rather_than_a_guess() {
        // A typo must not silently pick a side: "of" is not "off".
        assert_eq!(parse_skills_command("/skills of"), SkillsCommand::Invalid);
        assert_eq!(parse_skills_command("/skills true"), SkillsCommand::Invalid);
        assert_eq!(parse_skills_command("/skills 1"), SkillsCommand::Invalid);
        assert_eq!(
            parse_skills_command("/skills enable"),
            SkillsCommand::Invalid
        );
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
mod maxoutput_command_tests {
    use super::{parse_maxoutput_command, MaxOutputCommand};

    #[test]
    fn parse_maxoutput_set() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput 8192"),
            MaxOutputCommand::Set(8192)
        ));
        assert!(matches!(
            parse_maxoutput_command("/mo 4096"),
            MaxOutputCommand::Set(4096)
        ));
    }

    #[test]
    fn parse_maxoutput_clear() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput clear"),
            MaxOutputCommand::Clear
        ));
    }

    #[test]
    fn parse_maxoutput_status_when_no_arg() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput"),
            MaxOutputCommand::Status
        ));
    }

    #[test]
    fn parse_maxoutput_rejects_garbage() {
        assert!(matches!(
            parse_maxoutput_command("/maxoutput abc"),
            MaxOutputCommand::Invalid
        ));
        assert!(matches!(
            parse_maxoutput_command("/maxoutput 0"),
            MaxOutputCommand::Invalid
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

    // Bug: extract_meta_tag found the tag span on `raw.to_lowercase()` but sliced `raw`
    // with those offsets. to_lowercase() can change byte length ('İ' U+0130 → "i̇"), so
    // with multi-byte content the raw slice landed mid-char and panicked the TUI.
    #[test]
    fn no_panic_when_lowercase_changes_byte_length() {
        let got = extract_meta_tag("İ<title>áéíóú</title>", "title");
        assert!(got.is_some(), "should extract without panicking: {got:?}");
        assert!(got.unwrap().contains('á'));
    }
}

#[cfg(test)]
mod goal_command_tests {
    use super::*;

    #[test]
    fn parse_goal_command_extracts_the_objective() {
        assert_eq!(
            parse_goal_command("/goal Add OAuth login and logout"),
            Ok("Add OAuth login and logout".to_string())
        );
    }

    #[test]
    fn parse_goal_command_short_alias_works() {
        assert_eq!(
            parse_goal_command("/g Fix the flaky test"),
            Ok("Fix the flaky test".to_string())
        );
    }

    #[test]
    fn parse_goal_command_trims_whitespace() {
        assert_eq!(
            parse_goal_command("/goal   Add login   "),
            Ok("Add login".to_string())
        );
    }

    #[test]
    fn parse_goal_command_empty_is_an_error() {
        assert!(parse_goal_command("/goal").is_err());
        assert!(parse_goal_command("/goal   ").is_err());
    }

    #[test]
    fn build_goal_activation_message_mentions_activate_goal_and_the_objective() {
        let msg = build_goal_activation_message("Add OAuth login");
        assert!(msg.contains("Add OAuth login"));
        assert!(msg.contains("activate_goal"));
        assert!(msg.contains("hard_conditions"));
        assert!(msg.contains("soft_criteria"));
    }
}

/// Replace the value of a `token=` query parameter with a masked stand-in.
///
/// The chat transcript is written to `conversation.jsonl` and `/sync push`
/// uploads it, so anything printed there leaves the machine. A URL is still
/// useful to see — host, path, whether a token is attached at all — but its
/// credential is not, and `mask_secret` keeps the last four characters so two
/// tokens can still be told apart.
pub fn redact_url_token(url: &str) -> String {
    let Some(at) = url.find("token=") else {
        return url.to_string();
    };
    let value_start = at + "token=".len();
    let value_end = url[value_start..]
        .find('&')
        .map(|offset| value_start + offset)
        .unwrap_or(url.len());
    format!(
        "{}{}{}",
        &url[..value_start],
        mask_secret(&url[value_start..value_end]),
        &url[value_end..]
    )
}

/// `COMMANDS` is the only door into the dispatchers: on submit, the first token
/// is looked up here, and anything that misses is sent to the model as plain
/// text. So a command can be written, tested and wired into the queue and still
/// be unreachable, because nobody added its row to the table — which is exactly
/// what happened to `/models`, `/search`, `/rename` and `/lang`. The reverse
/// also happened: `/paste` had a row, a menu entry and a queue rule, and no arm
/// anywhere, so choosing it did nothing.
///
/// These two tests close both directions. They read the dispatcher sources at
/// compile time, which is crude, but the alternative is asking Rust to
/// enumerate its own match arms, and it can't.
#[cfg(test)]
mod command_wiring_tests {
    use super::{resolve_command_token, COMMANDS};
    use crate::tui::app_session_state::command_needs_async;

    const SYNC_DISPATCHER: &str = include_str!("commands.rs");
    const ASYNC_DISPATCHER: &str = include_str!("app_session_state.rs");

    /// Every `"/word"` string literal in a source file. A match arm names the
    /// command it handles exactly this way, and so do the queue-routing lists.
    /// Paths like `"/v1/messages"` are excluded by the second `/`.
    fn command_literals(source: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        for (start, _) in source.match_indices("\"/") {
            let rest = &source[start + 1..];
            let Some(end) = rest.find('"') else { continue };
            let literal = &rest[..end];
            let name = &literal[1..];
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c == '-' || c == '?')
            {
                found.push(literal.to_string());
            }
        }
        found.sort();
        found.dedup();
        found
    }

    /// If the code names a command, a person must be able to type it.
    #[test]
    fn every_command_the_code_names_can_be_typed() {
        let mut unreachable: Vec<String> = Vec::new();
        for source in [SYNC_DISPATCHER, ASYNC_DISPATCHER] {
            for literal in command_literals(source) {
                if resolve_command_token(&literal).is_none() {
                    unreachable.push(literal);
                }
            }
        }
        unreachable.sort();
        unreachable.dedup();
        assert!(
            unreachable.is_empty(),
            "these commands have code but no row in COMMANDS, so typing them \
             sends the text to the model instead: {unreachable:?}"
        );
    }

    /// And if the menu offers a command, something must happen when it is run.
    #[test]
    fn every_listed_command_reaches_a_dispatcher_arm() {
        let mut orphaned: Vec<String> = Vec::new();
        for (name, short, _) in COMMANDS {
            for token in [format!("/{name}"), format!("/{short}")] {
                let quoted = format!("\"{token}\"");
                // An async-only command is absent from the sync dispatcher on
                // purpose; `command_needs_async` is what routes it away.
                let dispatcher = if command_needs_async(&token) {
                    ASYNC_DISPATCHER
                } else {
                    SYNC_DISPATCHER
                };
                if !dispatcher.contains(&quoted) {
                    orphaned.push(token);
                }
            }
        }
        orphaned.sort();
        orphaned.dedup();
        assert!(
            orphaned.is_empty(),
            "these commands are offered in the menu but no arm handles them, \
             so running them does nothing: {orphaned:?}"
        );
    }
}

#[cfg(test)]
mod redact_url_token_tests {
    use super::redact_url_token;

    // The token below is fake on purpose. This test once carried a live server
    // token, copied from a real log line, in the very commit that stopped the
    // TUI printing live tokens. Never paste a real one here: tests ship with the
    // repository.
    #[test]
    fn the_token_is_masked_and_the_rest_survives() {
        let masked = redact_url_token(
            "ws://example.invalid:8181/ws/chat?token=blazer_notARealTokenOnlyForTests_TAIL",
        );
        assert!(masked.starts_with("ws://example.invalid:8181/ws/chat?token="));
        assert!(!masked.contains("notARealTokenOnlyForTests"));
        assert!(
            masked.ends_with("TAIL"),
            "the tail stays, to tell tokens apart: {masked}"
        );
    }

    #[test]
    fn a_token_followed_by_other_params_keeps_them() {
        let masked = redact_url_token("ws://h/ws?token=secretsecret&surface=tui");
        assert!(masked.ends_with("&surface=tui"));
        assert!(!masked.contains("secretsecret"));
    }

    #[test]
    fn a_url_with_no_token_is_untouched() {
        let url = "ws://server:8181/ws/chat";
        assert_eq!(redact_url_token(url), url);
    }
}
