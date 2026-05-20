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
    ("thinking", "t", "Toggle bloque de pensamiento"),
    ("attach", "att", "Adjuntar imagen del portapapeles o ruta"),
    (
        "revert",
        "rv",
        "Restaurar archivos a un snapshot anterior y truncar mensajes",
    ),
    ("help", "h", "Mostrar comandos disponibles"),
];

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
    let title_is_valid = codex_core::sanitize_session_title(session_name).is_some();
    let preview_is_valid = session_preview.and_then(codex_core::sanitize_session_preview).is_some();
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

pub fn extract_meta_tag(raw: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = raw.find(&open)?;
    let content_start = start + open.len();
    let end_rel = raw[content_start..].find(&close)?;
    let end = content_start + end_rel;
    let content = normalize_inline_text(&raw[content_start..end]);
    if content.is_empty() {
        None
    } else {
        Some(content)
    }
}
