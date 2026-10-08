use crate::protocol::AgentMessage;
use blazer_common::llm::ImageAttachment;
use std::collections::BTreeMap;

// =============================================================================
// JSON helpers
// =============================================================================

pub(super) fn parse_json_string_value(value: &serde_json::Value) -> serde_json::Value {
    value
        .as_str()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.trim()).ok())
        .unwrap_or_else(|| value.clone())
}

pub(super) fn string_field(value: &serde_json::Value, keys: &[&str]) -> Option<String> {
    let object = value.as_object()?;
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
    })
}

pub(super) fn tool_name_field(value: &serde_json::Value) -> Option<String> {
    string_field(value, &["tool_name", "toolName", "tool"])
        .or_else(|| string_field(value, &["name"]).filter(|name| name != "mcp_call"))
}

// =============================================================================
// MCP helpers
// =============================================================================

pub(super) fn split_mcp_tool_reference(reference: &str) -> (Option<String>, String) {
    if let Some((server, tool)) = reference.split_once('/') {
        let server = server.trim();
        let tool = tool.trim();
        if !server.is_empty() && !tool.is_empty() {
            return (Some(server.to_string()), tool.to_string());
        }
    }

    (None, reference.trim().to_string())
}

pub(super) fn mcp_arguments_without_transport_fields(
    value: &serde_json::Value,
    nested_arguments: Option<serde_json::Value>,
) -> serde_json::Value {
    if let Some(arguments) = nested_arguments {
        return parse_json_string_value(&arguments);
    }

    let Some(object) = value.as_object() else {
        return serde_json::Value::Object(serde_json::Map::new());
    };

    let mut args = object.clone();
    for key in [
        "server_name",
        "serverName",
        "server",
        "tool_name",
        "toolName",
        "tool",
        "name",
    ] {
        args.remove(key);
    }

    serde_json::Value::Object(args)
}

// =============================================================================
// Content processing helpers
// =============================================================================

/// Scan a tool-results block for screenshot output lines of the form:
///   path: /some/file.png
///   data:image/...;base64,...
///
/// Each such pair is turned into an `ImageAttachment`; the `data:image/` line is
/// stripped from the returned text so the model doesn't receive redundant raw
/// base64 as text (saves tokens and avoids confusing non-vision models).
pub fn extract_tool_result_images(block: &str) -> (String, Vec<ImageAttachment>) {
    let mut images: Vec<ImageAttachment> = Vec::new();
    let mut cleaned_lines: Vec<&str> = Vec::new();
    let mut skip_next = false;

    let lines: Vec<&str> = block.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if skip_next {
            skip_next = false;
            i += 1;
            continue;
        }
        let line = lines[i];
        // Standalone data URL (e.g. browser_screenshot output): lift as image attachment
        // and strip the base64 blob from the text so it isn't tokenised as a string.
        if line.starts_with("data:image/") {
            let mime = line
                .strip_prefix("data:")
                .and_then(|s| s.split(';').next())
                .unwrap_or("image/png")
                .to_string();
            images.push(ImageAttachment {
                path: line.to_string(),
                mime_type: mime,
            });
            i += 1;
            continue;
        }
        if let Some(path) = line.strip_prefix("path: ") {
            let path = path.trim();
            // Peek ahead: if the next line is a data URL, consume it as an image
            if let Some(next) = lines.get(i + 1) {
                if next.starts_with("data:image/") {
                    images.push(ImageAttachment::from_path(path));
                    cleaned_lines.push(line); // keep the "path: ..." hint for context
                    skip_next = true;
                    i += 1;
                    continue;
                }
            }
            if looks_like_image_path(path) {
                images.push(ImageAttachment::from_path(path));
            }
        }
        cleaned_lines.push(line);
        i += 1;
    }

    (cleaned_lines.join("\n"), images)
}

pub(super) fn looks_like_image_path(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    )
}

/// Remove only the thinking, keeping everything else the model wrote.
///
/// The narrow companion to `strip_model_internal_blocks`, which also drops
/// `<tool_call>` — right for deciding whether a turn said anything to the user,
/// wrong for the text we persist and replay, where the model needs to see the
/// call it made.
pub fn strip_thinking_blocks(content: &str) -> String {
    let mut out = content.to_string();
    for tag in ["think", "thinking"] {
        out = strip_named_tag_blocks(&out, tag);
    }
    out
}

pub(super) fn strip_model_internal_blocks(content: &str) -> String {
    let mut out = content.to_string();
    for tag in ["think", "thinking", "tool_call", "tool_action"] {
        out = strip_named_tag_blocks(&out, tag);
    }
    out
}

pub(super) fn is_model_internal_only_response(visible_response: &str) -> bool {
    let normalized = visible_response
        .trim()
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();

    normalized.is_empty()
        || normalized == "no response needed"
        || normalized == "no response needed for internal thought"
}

/// Detects a reply that TRIED to call a tool and got the wrapper wrong, so the
/// parser saw nothing and the turn would end with the attempt sitting in the
/// visible answer as text.
///
/// Observed with deepseek-v4-flash through a relay, which emitted
/// `<▌▌DSML▌▌tool_call>{...}</▌▌DSML▌▌tool_call>` — its own special-token
/// wrapper instead of the plain tag. `looks_like_announced_action` does not
/// catch this: the prose around it ("Primero verifico herramientas básicas y
/// red:") carries an action verb but no intent phrase, so the turn died
/// silently with a perfectly good tool call one delimiter away from running.
///
/// Evidence, not a guess about intent: a `<` opening something whose name is
/// `tool_call`/`tool_action` is a model trying to act. Prose that merely
/// mentions the words does not match, and a false positive costs the same one
/// round-trip the announced-action nudge already accepts.
pub(super) fn looks_like_malformed_tool_call(visible_response: &str) -> bool {
    const NAMES: [&str; 2] = ["tool_call", "tool_action"];
    // Whatever sits between `<` and the name is the wrapper the model invented.
    // Bounded so an unrelated `<` far earlier in the text cannot pair with it.
    const MAX_WRAPPER_BYTES: usize = 32;

    NAMES.iter().any(|name| {
        visible_response.match_indices(name).any(|(at, _)| {
            let before = &visible_response[..at];
            // Byte window, snapped to a character boundary before slicing.
            // The same arithmetic in parser.rs killed a swarm coordinator by
            // cutting through an 'í'; this copy runs on EVERY assistant reply,
            // so on a Spanish conversation it was the likelier of the two.
            let window_start = crate::tools::parser::floor_char_boundary(
                before,
                before.len().saturating_sub(MAX_WRAPPER_BYTES),
            );
            let window = &before[window_start..];
            match window.rfind('<') {
                // An intervening `>` means the `<` already closed its own tag.
                Some(open) => !window[open..].contains('>'),
                None => false,
            }
        })
    })
}

/// Detects an assistant reply that ANNOUNCES a tool action in prose instead of
/// emitting a `<tool_call>` block (observed with chatty models, e.g. "déjame
/// mirar cómo están montados…" — the turn then ends with nothing executed and
/// the user has to nudge the model manually).
/// Deliberately conservative: an intent phrase AND an action verb must both
/// appear, and questions to the user or conversational closers never match.
/// A false positive costs one extra model round-trip; a false negative leaves
/// the turn silently dead.
pub(super) fn looks_like_announced_action(visible_response: &str) -> bool {
    static INTENT_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static FIRST_PERSON_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static ACTION_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();

    let text = visible_response.trim();
    if text.is_empty() || text.ends_with('?') {
        // Asking the user something is a legitimate final answer.
        return false;
    }
    let lower = text.to_lowercase();
    if lower.contains("let me know") || lower.contains("let you know") {
        // Conversational closer, not an announced action.
        return false;
    }
    // An offer that waits for the person is not an announcement: «dime y lo
    // lanzo de nuevo» promises nothing until they answer. It matched the
    // first-person rule below (`lanzo de`) and sent the model back twice to say
    // the same closing sentence — three copies on screen, three model calls.
    // Sentences that hang on the person's say-so are left out before judging
    // the rest.
    const WAITS_FOR_THE_PERSON: [&str; 14] = [
        "si quieres",
        "si prefieres",
        "si lo deseas",
        "si te parece",
        "cuando quieras",
        "dime ",
        "avísame",
        "avisame",
        "if you want",
        "if you'd like",
        "if you like",
        "just say",
        "tell me",
        "when you're ready",
    ];
    let lower: String = lower
        .split(|c: char| matches!(c, '.' | '!' | '\n' | ';'))
        .filter(|sentence| {
            !WAITS_FOR_THE_PERSON
                .iter()
                .any(|marker| sentence.contains(marker))
        })
        .collect::<Vec<_>>()
        .join(". ");
    if lower.trim().is_empty() {
        return false;
    }
    // Spanish announces an action in the plain present indicative far more
    // often than with a periphrasis: "leo el README", not "voy a leer el
    // README". The intent list below only had the periphrastic forms, so the
    // most natural way to say it in Spanish fell straight through and the turn
    // died — observed with Kimi: "así que elijo el de blazer".
    //
    // The determiner/quote/path that has to follow is what keeps this from
    // firing on prose: it separates "elijo el de blazer" from "Leo dijo que".
    //
    // `listo` is deliberately absent. It is an adjective far more often than a
    // verb in Spanish ("ya está listo"), and the determiner rule does not save
    // it — "listo para producción" reads exactly like an announcement.
    let first_person = FIRST_PERSON_RE.get_or_init(|| {
        regex::Regex::new(
            r#"\b(?:leo|miro|reviso|repaso|busco|abro|ejecuto|lanzo|corro|compruebo|verifico|valido|analizo|exploro|consulto|inspecciono|elijo|empiezo|pruebo)\s+(?:el|la|los|las|un|una|unos|unas|mi|su|este|esta|ese|esa|aquel|primero|ahora|en|de|a|con|por|para|["'`./~])"#,
        )
        .expect("first-person regex compiles")
    });
    if first_person.is_match(&lower) {
        return true;
    }
    let intent = INTENT_RE.get_or_init(|| {
        regex::Regex::new(
            r"\b(?:let me|i'll|i will|i'm going to|i am going to|voy a|déjame|dejame|permíteme|permiteme|procedo a|ahora voy|primero voy)(?:\s|$)",
        )
        .expect("intent regex compiles")
    });
    let action = ACTION_RE.get_or_init(|| {
        regex::Regex::new(
            r"\b(?:check|look|inspect|read|search|explor\w*|run|list|open|examin\w*|review|verif\w*|fetch|find|grep|analy\w*|mirar|revis\w*|leer|buscar|ejecut\w*|listar|abrir|comprobar|ver)\b",
        )
        .expect("action regex compiles")
    });
    intent.is_match(&lower) && action.is_match(&lower)
}

pub(super) fn strip_named_tag_blocks(content: &str, tag: &str) -> String {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let mut output = content.to_string();

    while let Some(start) = output.find(&open) {
        let search_from = start + open.len();
        let Some(end_rel) = output[search_from..].find(&close) else {
            output.truncate(start);
            break;
        };
        let end = search_from + end_rel + close.len();
        output.replace_range(start..end, "");
    }

    output
}

// =============================================================================
// Utility helpers
// =============================================================================

pub(super) fn elapsed_ms_u64(started: std::time::Instant) -> u64 {
    let elapsed = started.elapsed().as_millis();
    elapsed.min(u64::MAX as u128) as u64
}

/// Truncate `s` to at most `n` bytes at a char boundary (used in skill reflection prompts).
pub(super) fn skill_truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", crate::char_safe_prefix(s, n))
    }
}

/// Extract the content of a single `<TAG>…</TAG>` pair from `s`.
pub(super) fn extract_xml_tag(s: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&close)? + start;
    Some(s[start..end].trim().to_string())
}

// =============================================================================
// Native tool-calling helpers
// =============================================================================

/// Keep only the native tool calls whose name is in the prompt allowlist —
/// the same policy the text-protocol parser applies. Dropped calls are
/// logged; they never reach the wire tail (every wire call must get exactly
/// one tool result back).
pub(super) fn filter_native_calls(
    calls: &[blazer_common::llm::NativeToolCall],
    prompt_tools: &[crate::tools::ToolType],
) -> Vec<blazer_common::llm::NativeToolCall> {
    calls
        .iter()
        .filter(|call| {
            let name = call.name.trim();
            let allowed = prompt_tools.iter().any(|tool| tool.name() == name);
            if !allowed {
                tracing::warn!("native tool call '{name}' not in prompt allowlist — dropped");
            }
            allowed
        })
        .cloned()
        .collect()
}

/// Render one native tool call as a canonical `<tool_call>` text block — the
/// exact shape the text protocol produces, so persisted sessions reparse
/// identically and older turns stay valid text in native mode.
pub(super) fn render_tool_call_block(name: &str, arguments: &serde_json::Value) -> String {
    format!(
        "<tool_call>{{\"name\": {}, \"arguments\": {}}}</tool_call>",
        serde_json::Value::String(name.to_string()),
        arguments
    )
}

/// The canonical text form of a TEXT-MODE assistant reply: the prose the user
/// saw, with every scrap of tool markup gone, plus one
/// [`render_tool_call_block`] per parsed call — the same shape native mode
/// persists, so neither a stored session nor the next request can tell which
/// protocol produced a turn.
///
/// A reply with no parsed call is returned untouched: there is nothing to
/// rebuild, and rewriting a plain answer would only lose what the model wrote.
///
/// Why the markup has to go even though the calls parse: sessions `7dd89161`
/// and `ad6e07df` (ornith 35B) show the model writing the opening tag twice,
/// `<tool_call>\n<tool_call>{…}</tool_call>`. The parser is lenient, so the
/// call ran — and then that exact text was persisted, re-sent, and copied by
/// the next reply, which opened the tag twice again. A model shown its own
/// malformed markup learns it.
pub(super) fn canonical_text_response(
    spoken: &str,
    calls: &[crate::tools::parser::ToolCallRequest],
) -> String {
    if calls.is_empty() {
        return spoken.to_string();
    }
    let mut rendered = crate::tools::parser::strip_tool_markup(spoken);
    for call in calls {
        rendered.push_str(&render_tool_call_block(&call.name, &call.arguments));
    }
    rendered
}

pub(super) fn build_profile_listing(
    profiles: &BTreeMap<String, crate::UserAgentProfile>,
) -> String {
    if profiles.is_empty() {
        return String::new();
    }
    let mut lines = vec!["\n\n---\nAvailable agent profiles (from user config):".to_string()];
    for (name, profile) in profiles {
        let provider_str = profile.provider.as_deref().unwrap_or("default provider");
        match profile.model.as_deref() {
            Some(model) => lines.push(format!(
                "- {} (base: {}, provider: {}, model: {})",
                name, profile.base, provider_str, model
            )),
            None => lines.push(format!(
                "- {} (base: {}, provider: {})",
                name, profile.base, provider_str
            )),
        }
    }
    lines.push("\nUse the `profile` field in sub_agent or swarm_spawn to select a profile. Omit to use the default provider.".to_string());
    lines.join("\n")
}

// =============================================================================
// Injection parsing helpers
// =============================================================================

/// Fold one sub-agent event into the running result accumulator.
///
/// Streamed `ResponseChunk`s are ACCUMULATED. The previous code did
/// `last_msg = text` per chunk, so the captured result was only the LAST streamed
/// token — usually the final "." — which is why blocking/async/swarm sub-agents
/// all came back as ".". A tool call resets the accumulator, so the captured
/// result is the sub-agent's final answer (the text after its last tool), not the
/// whole transcript. Returns `Some(err)` when the caller should stop.
pub(super) fn fold_subagent_result(acc: &mut String, msg: &AgentMessage) -> Option<String> {
    match msg {
        AgentMessage::ResponseChunk(text) => {
            acc.push_str(text);
            None
        }
        AgentMessage::ToolRequest { .. } => {
            // Text before a tool call is interim reasoning; the final answer is
            // whatever the agent says after its last tool. Reset to keep that.
            acc.clear();
            None
        }
        // A turn that stopped because the context is nearly full is a pause,
        // not a fault: it ends the turn like an error does, but the report the
        // coordinator reads must not call it one, or the coordinator gives up
        // on a member that is only waiting to be told to carry on.
        AgentMessage::Error { message } if super::is_turn_paused_notice(message) => {
            Some(format!("sub_agent paused: {message}"))
        }
        AgentMessage::Error { message } => Some(format!("sub_agent error: {message}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_only_image_result_becomes_image_attachment() {
        let (clean, images) = extract_tool_result_images(
            "[Tool: browser_screenshot]\npath: /tmp/blazer-browser-screenshot-1.jpg\nsize_bytes: 123\n",
        );
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].path, "/tmp/blazer-browser-screenshot-1.jpg");
        assert!(clean.contains("path: /tmp/blazer-browser-screenshot-1.jpg"));
    }

    #[test]
    fn a_plan_written_from_a_reply_is_the_reply_and_not_the_reasoning() {
        // Seen on 2026-08-22: a research plan whose "## Plan" section opened
        // with `<think>Still blocked. OK, I'll proceed with domain knowledge`.
        // The next turn reads that file back as the plan, so the reasoning
        // becomes the record.
        let raw = "<think>El usuario quiere conectores de 6 posiciones.</think>\
                   ## Plan\n1. Confirmar el baseline Mega-Fit";
        let plan = strip_thinking_blocks(raw);
        assert!(!plan.contains("<think>"));
        assert!(!plan.contains("El usuario quiere"));
        assert!(plan.contains("Confirmar el baseline"));
    }

    #[test]
    fn thinking_cut_off_mid_sentence_still_leaves_the_content() {
        // Observed on the MI50: the reply hit the output cap while still inside
        // its own reasoning, so `</think>` never arrived. Pairing tags would
        // have left the entire unterminated block sitting in the answer — which
        // is exactly how a transcript ends up being nothing but thinking.
        let cut = "Un momento.\n<think>Vale, primero reviso el índice y luego";
        let kept = strip_thinking_blocks(cut);
        assert_eq!(kept, "Un momento.\n");
    }

    #[test]
    fn thinking_leaves_the_content_but_the_tool_call_stays() {
        // The turn is persisted and replayed from `content`, while the thinking
        // travels separately as `reasoning_content`. Leaving it in both sends
        // the model its own reasoning twice and doubles what the next turn has
        // to re-process.
        //
        // `strip_model_internal_blocks` is the wrong tool here: it also removes
        // `<tool_call>`, which the text protocol needs in history so the model
        // can see the call it just made.
        let raw = "<think>Let me check.</think>Voy a mirarlo.\n                   <tool_call>{\"name\": \"read\"}</tool_call>";
        let kept = strip_thinking_blocks(raw);
        assert!(!kept.contains("Let me check"), "the thinking is gone");
        assert!(kept.contains("Voy a mirarlo."), "the answer stays");
        assert!(
            kept.contains("<tool_call>"),
            "the tool call stays: history is what shows the model what it called"
        );
    }

    #[test]
    fn strips_thinking_only_visible_content() {
        let visible = strip_model_internal_blocks("<think>Let's do it.</think>");
        assert!(visible.trim().is_empty());
    }

    #[test]
    fn profile_listing_appended_to_system_prompt() {
        let mut profiles: BTreeMap<String, crate::UserAgentProfile> = BTreeMap::new();
        profiles.insert(
            "fast-explore".into(),
            crate::UserAgentProfile {
                base: "explore".into(),
                provider: Some("deepseek".into()),
                ..Default::default()
            },
        );
        profiles.insert(
            "local-exec".into(),
            crate::UserAgentProfile {
                base: "execute".into(),
                provider: None,
                ..Default::default()
            },
        );
        let listing = build_profile_listing(&profiles);
        assert!(
            listing.contains("fast-explore"),
            "listing must include 'fast-explore'"
        );
        assert!(
            listing.contains("explore"),
            "listing must include base type"
        );
        assert!(
            listing.contains("deepseek"),
            "listing must include provider id"
        );
        assert!(
            listing.contains("local-exec"),
            "listing must include 'local-exec'"
        );
        assert!(
            listing.contains("default provider"),
            "listing must note default provider"
        );
    }

    #[test]
    fn a_tool_call_in_the_wrong_wrapper_is_recognised_as_an_attempt() {
        // The exact shape deepseek-v4-flash produced through the relay.
        assert!(looks_like_malformed_tool_call(
            "Primero verifico:\n\n<\u{258c}\u{258c}DSML\u{258c}\u{258c}tool_call>{\"name\": \"workspace_exec\"}</\u{258c}\u{258c}DSML\u{258c}\u{258c}tool_call>"
        ));
        assert!(looks_like_malformed_tool_call(
            "<|tool_call|>{\"name\": \"read_file\"}"
        ));
        assert!(looks_like_malformed_tool_call("<function=tool_call>"));
    }

    #[test]
    fn prose_about_tool_calls_is_not_an_attempt() {
        // Blazer's own docs and answers talk about the tag constantly.
        assert!(!looks_like_malformed_tool_call(
            "The parser accepts a tool_call block and ignores anything else."
        ));
        assert!(!looks_like_malformed_tool_call(
            "Mira <code>parser.rs</code>: ahí se define el formato tool_call."
        ));
        // A `<` too far away must not pair with the name.
        assert!(!looks_like_malformed_tool_call(
            "<p>filler filler filler filler filler filler</p> tool_call"
        ));
    }

    /// The exact reply Kimi ended a turn on, word for word. It announced a
    /// read, called nothing, and the turn closed with the user staring at a
    /// plan — the "se calla al ir a usar una tool" report.
    ///
    /// It missed on both halves: no periphrastic intent phrase, and `leo` /
    /// `elijo` are present indicative where the verb list only had infinitives.
    #[test]
    fn spanish_present_indicative_counts_as_an_announced_action() {
        assert!(looks_like_announced_action(
            "Hay muchos READMEs. Para un test rápido, leo el principal de la raíz si existe, \
             o el de uno de los proyectos propios. No hay README en la raíz, así que elijo \
             el de blazer (parece el proyecto principal del entorno)."
        ));
        assert!(looks_like_announced_action(
            "Reviso el archivo de configuración."
        ));
        assert!(looks_like_announced_action(
            "Primero compruebo la ruta ./src y sigo."
        ));
        assert!(looks_like_announced_action("Ejecuto los tests del crate."));
    }

    /// The determiner that has to follow is the whole reason this can be
    /// widened safely: it separates an announcement from prose that happens to
    /// contain one of these words.
    #[test]
    fn prose_that_merely_contains_the_verb_is_not_an_announcement() {
        // A name, not a verb.
        assert!(!looks_like_announced_action(
            "Leo dijo que el fichero estaba vacío."
        ));
        // An adjective, not a verb.
        assert!(!looks_like_announced_action(
            "Ya está listo para producción."
        ));
        // Past tense: a report of work done, which is a legitimate final answer.
        assert!(!looks_like_announced_action(
            "Revisé el README y no menciona el runner."
        ));
        // A question is always a legitimate ending.
        assert!(!looks_like_announced_action(
            "¿Reviso el archivo de configuración?"
        ));
    }

    /// The report: a rejected video, then «Si quieres probarlo más adelante, dime
    /// y lo lanzo de nuevo» — an offer, not an announcement. It was nudged twice.
    #[test]
    fn an_offer_that_waits_for_the_person_is_not_an_announcement() {
        assert!(!looks_like_announced_action(
            "El vídeo no se generó: rechazaste la llamada, así que no hay nada que mostrar. \
             Si quieres probarlo más adelante, dime y lo lanzo de nuevo (puedo cambiar el \
             prompt o el tier)."
        ));
        assert!(!looks_like_announced_action(
            "Dime cuándo y lo ejecuto en el entorno de pruebas."
        ));
        assert!(!looks_like_announced_action(
            "If you want, I'll run the tests afterwards."
        ));
        // But a real announcement next to a polite closer is still caught.
        assert!(looks_like_announced_action(
            "Reviso el archivo de configuración. Si quieres algo más, dime."
        ));
    }

    #[test]
    fn announced_action_detection() {
        // Real k3-style failures: prose announcing intent, no <tool_call> emitted.
        assert!(looks_like_announced_action(
            "déjame mirar cómo están montados los dos proyectos"
        ));
        assert!(looks_like_announced_action(
            "Perfecto, voy a mirar cómo están montados…"
        ));
        assert!(looks_like_announced_action(
            "Let me first check what plan_write accepts and what the plans directory looks like."
        ));
        assert!(looks_like_announced_action("I'll run the tests now."));
        assert!(looks_like_announced_action(
            "I'm going to inspect the relay handler before changing it."
        ));
        assert!(looks_like_announced_action(
            "Ahora voy a ejecutar los tests."
        ));

        // Legitimate final answers must NOT be nudged.
        assert!(!looks_like_announced_action(
            "Voy a explicarte cómo funciona el sistema."
        ));
        assert!(!looks_like_announced_action(
            "La estructura del proyecto es la siguiente: crates/ y web/."
        ));
        assert!(!looks_like_announced_action("¿Quieres que lo revise?"));
        assert!(!looks_like_announced_action(
            "Let me know if you need more details."
        ));
        assert!(!looks_like_announced_action(
            "I said I'd look but I didn't include the tool calls."
        ));
        assert!(!looks_like_announced_action(""));
        assert!(!looks_like_announced_action(
            "The parser lives in crates/blazer-core/src/tools/parser.rs."
        ));
    }

    #[test]
    fn filter_native_calls_applies_the_prompt_allowlist() {
        let calls = vec![
            blazer_common::llm::NativeToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "/a"}),
            },
            blazer_common::llm::NativeToolCall {
                id: "c2".into(),
                name: "not_a_real_tool".into(),
                arguments: serde_json::json!({}),
            },
        ];
        let allowed = filter_native_calls(&calls, &[crate::tools::ToolType::ReadFile]);
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].id, "c1");
        assert_eq!(allowed[0].name, "read_file");
    }

    // =====================================================================
    // canonical_text_response — the reply a text-mode turn persists
    //
    // Live bug (sessions 7dd89161 and ad6e07df, ornith 35B): the model wrote
    // the opening tag twice, `<tool_call>\n<tool_call>{…}</tool_call>`.
    // The parser is lenient, so the call ran — but that broken markup is what
    // got persisted and re-sent, and the model copied its own mistake into the
    // next call, then the next.
    // =====================================================================

    fn bash_calls(spoken: &str) -> Vec<crate::tools::parser::ToolCallRequest> {
        crate::tools::parse_tool_calls(spoken, &[crate::tools::ToolType::Bash])
    }

    /// The whole point of the rebuild: canonical text must reparse into exactly
    /// the calls it was built from. A leftover scrap of markup would reparse
    /// into a SECOND call of the same tool, and the turn would run it twice.
    #[track_caller]
    fn assert_reparses_to(canonical: &str, calls: &[crate::tools::parser::ToolCallRequest]) {
        let reparsed = bash_calls(canonical);
        assert_eq!(reparsed.len(), calls.len(), "call count in {canonical:?}");
        for (got, want) in reparsed.iter().zip(calls) {
            assert_eq!(got.name, want.name);
            assert_eq!(got.arguments, want.arguments);
        }
    }

    #[test]
    fn canonical_text_response_rewrites_a_doubly_opened_tool_call() {
        let spoken = "Lo miro.\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            canonical_text_response(spoken, &calls),
            "Lo miro.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
        );
    }

    #[test]
    fn canonical_text_response_rewrites_a_triply_opened_tool_call() {
        let spoken = "<tool_call>\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            canonical_text_response(spoken, &calls),
            "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
        );
    }

    #[test]
    fn canonical_text_response_keeps_the_prose_written_before_the_call() {
        let spoken = "Primero reviso el índice.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        let canonical = canonical_text_response(spoken, &calls);
        assert!(
            canonical.starts_with("Primero reviso el índice.\n"),
            "prose survives: {canonical:?}"
        );
    }

    #[test]
    fn canonical_text_response_renders_both_calls_of_a_two_call_reply() {
        let spoken = "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>ahora el otro<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"pwd\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 2);
        assert_eq!(
            canonical_text_response(spoken, &calls),
            "ahora el otro<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call><tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"pwd\"}}</tool_call>"
        );
    }

    /// No parsed call means no reconstruction: a plain answer is stored exactly
    /// as the model wrote it, markup and all.
    #[test]
    fn canonical_text_response_leaves_a_callless_reply_alone() {
        let spoken = "No hace falta ninguna herramienta.";
        assert_eq!(canonical_text_response(spoken, &[]), spoken);
    }

    /// A lone opening tag is what the model degenerated into: the parser reads
    /// it as a truncated call, so the canonical text must not carry it.
    #[test]
    fn canonical_text_response_drops_loose_tags() {
        let spoken =
            "Listo<tool_call><tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        let canonical = canonical_text_response(spoken, &calls);
        assert_eq!(canonical.matches("<tool_call>").count(), 1, "{canonical:?}");
        assert_reparses_to(&canonical, &calls);
    }

    /// deepseek-v4-flash wears its own envelope around the block. The parser
    /// tolerates it, so the call is real and the markup must not survive: it
    /// would reparse into a second call of the same tool.
    #[test]
    fn canonical_text_response_drops_a_wrapped_tool_call_the_parser_accepted() {
        let spoken = "<｜DSML｜tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</｜DSML｜tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1, "the parser accepts the wrapper");
        let canonical = canonical_text_response(spoken, &calls);
        assert_eq!(
            canonical,
            "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
        );
        assert_reparses_to(&canonical, &calls);
    }

    /// A fenced block is the model EXPLAINING the format, which the parser
    /// leaves alone — so it is prose, and it stays in the stored answer.
    #[test]
    fn canonical_text_response_keeps_a_fenced_example_of_the_format() {
        let spoken = "El formato es:\n```\n<tool_call>{\"name\": \"bash\"}</tool_call>\n```\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        let canonical = canonical_text_response(spoken, &calls);
        assert!(
            canonical.contains("```\n<tool_call>{\"name\": \"bash\"}</tool_call>\n```"),
            "the example survives: {canonical:?}"
        );
        assert_reparses_to(&canonical, &calls);
    }

    #[test]
    fn canonical_text_response_rebuilds_every_case_reparsing_to_the_same_calls() {
        for spoken in [
            "Lo miro.\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>",
            "<tool_call>\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>",
            "<tool_call><tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}",
            "Primero.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>Despues.",
            "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>ahora el otro<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"pwd\"}}</tool_call>",
        ] {
            let calls = bash_calls(spoken);
            assert!(!calls.is_empty(), "test input must parse: {spoken:?}");
            assert_reparses_to(&canonical_text_response(spoken, &calls), &calls);
        }
    }

    #[test]
    fn render_tool_call_block_reparses_with_the_text_parser() {
        let block = render_tool_call_block("bash", &serde_json::json!({"command": "ls -la"}));
        assert_eq!(
            block,
            r#"<tool_call>{"name": "bash", "arguments": {"command":"ls -la"}}</tool_call>"#
        );
        // The canonical render must be indistinguishable from model-emitted text.
        let parsed = crate::tools::parse_tool_calls(&block, &[crate::tools::ToolType::Bash]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "bash");
        assert_eq!(parsed[0].arguments["command"], "ls -la");
    }
}
