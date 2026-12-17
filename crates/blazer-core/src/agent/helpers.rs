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
        // Audio or video read_file handed over on purpose.
        if let Some(path) = line.strip_prefix("media: ") {
            images.push(ImageAttachment::from_path(path.trim()));
            cleaned_lines.push(line);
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
/// wrapper instead of the plain tag, so the turn died silently with a perfectly
/// good tool call one delimiter away from running.
///
/// Evidence, not a guess about intent: a `<` opening something whose name is
/// `tool_call`/`tool_action` is a model trying to act. Prose that merely
/// mentions the words does not match, and a false positive costs one extra
/// model round-trip.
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
///
/// Test-only: the loop itself keeps the refused names through
/// `filter_native_calls_detailed`, so its log names them.
#[cfg(test)]
pub(super) fn filter_native_calls(
    calls: &[blazer_common::llm::NativeToolCall],
    prompt_tools: &[crate::tools::ToolType],
) -> Vec<blazer_common::llm::NativeToolCall> {
    filter_native_calls_detailed(calls, prompt_tools).kept
}

/// The same filter, keeping the names it refused. The per-call log line names
/// them: a provider dropped call is a model that DID ask for something, and
/// that is the difference between a silent model and a refused host.
pub(super) struct FilteredNativeCalls {
    pub(super) kept: Vec<blazer_common::llm::NativeToolCall>,
    pub(super) dropped: Vec<String>,
}

/// A call the model wrote in the text protocol that a provider handed back
/// through its native channel.
///
/// GLM 5.3 Flash by the Mistral API does exactly that (wire log, 2026-12-06,
/// lote 117): the whole `{"name": …, "arguments": …}` object arrives as the
/// `name` of a native tool call, with `arguments` empty. The host refused it as
/// "a name that is not a tool" and the turn ended with nothing run, so a model
/// that had called was indistinguishable from one that had gone quiet.
///
/// Only the shape is read here; whether the name is a tool offered this turn is
/// the caller's decision.
fn text_call_in_a_native_name(
    name: &str,
    arguments: &serde_json::Value,
) -> Option<(String, serde_json::Value)> {
    let trimmed = name.trim();
    let raw = trimmed
        .strip_prefix("<tool_call>")
        .unwrap_or(trimmed)
        .trim();
    let raw = raw.strip_suffix("</tool_call>").unwrap_or(raw).trim();
    if !raw.starts_with('{') {
        return None;
    }
    let written: serde_json::Value = serde_json::from_str(raw).ok()?;
    let tool = written.get("name")?.as_str()?.trim().to_string();
    if tool.is_empty() {
        return None;
    }
    // `arguments` as a JSON object, or as a string carrying JSON — providers
    // disagree about which one a function call's arguments are.
    let carried = match written.get("arguments") {
        Some(serde_json::Value::Object(_)) => written.get("arguments").cloned(),
        Some(serde_json::Value::String(text)) => Some(
            serde_json::from_str::<serde_json::Value>(text)
                .unwrap_or_else(|_| serde_json::Value::String(text.clone())),
        ),
        _ => None,
    };
    let own_is_empty = match arguments {
        serde_json::Value::Null => true,
        serde_json::Value::Object(map) => map.is_empty(),
        _ => false,
    };
    let arguments = if own_is_empty {
        carried.unwrap_or_else(|| serde_json::json!({}))
    } else {
        arguments.clone()
    };
    Some((tool, arguments))
}

pub(super) fn filter_native_calls_detailed(
    calls: &[blazer_common::llm::NativeToolCall],
    prompt_tools: &[crate::tools::ToolType],
) -> FilteredNativeCalls {
    let offered = |name: &str| prompt_tools.iter().any(|tool| tool.name() == name);
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    for call in calls {
        let name = call.name.trim();
        if offered(name) {
            kept.push(call.clone());
            continue;
        }
        // The text protocol's own block, delivered through the native channel:
        // a model that writes `<tool_call>{…}</tool_call>` and a provider that
        // parses the model's tokens into a function call whose name is the
        // whole object. The call ran nowhere until this read it.
        if let Some((tool, arguments)) = text_call_in_a_native_name(name, &call.arguments) {
            if offered(&tool) {
                tracing::warn!(
                    "native tool call carried the text protocol's JSON in its name; ran as '{tool}'"
                );
                kept.push(blazer_common::llm::NativeToolCall {
                    name: tool,
                    arguments,
                    ..call.clone()
                });
            } else {
                tracing::warn!(
                    "native tool call '{tool}' (written as JSON in the name) not in prompt allowlist — dropped"
                );
                dropped.push(tool);
            }
            continue;
        }
        // The provider parsed the model's own tool tokens and left the
        // closing markup glued to the name ("web_search</parameter>\n
        // </invoke", live 2026-11-02). A tool name never holds `<` or
        // whitespace, so the part before them is the name the model wrote.
        let head = name
            .split(|c: char| c == '<' || c.is_whitespace())
            .next()
            .unwrap_or("");
        if !head.is_empty() && offered(head) {
            tracing::warn!("native tool call '{name}' had markup glued on; ran as '{head}'");
            let mut repaired = call.clone();
            repaired.name = head.to_string();
            kept.push(repaired);
            continue;
        }
        tracing::warn!("native tool call '{name}' not in prompt allowlist — dropped");
        dropped.push(name.to_string());
    }
    FilteredNativeCalls { kept, dropped }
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

/// The text-protocol view of a history that may hold native messages (turns
/// kept in their wire form, then a switch to a model in text mode): calls are
/// written back as `<tool_call>` blocks after the prose, and `tool` results
/// become the user message the text protocol uses, consecutive ones merged.
/// A request without tool schemas must not carry native calls.
pub(super) fn text_protocol_view(
    messages: Vec<blazer_common::llm::ChatMessage>,
) -> Vec<blazer_common::llm::ChatMessage> {
    let mut out: Vec<blazer_common::llm::ChatMessage> = Vec::with_capacity(messages.len());
    for mut message in messages {
        if let Some(calls) = message.tool_calls.take().filter(|c| !c.is_empty()) {
            for call in &calls {
                message
                    .content
                    .push_str(&render_tool_call_block(&call.name, &call.arguments));
            }
        }
        if message.role == "tool" {
            message.role = "user".to_string();
            message.tool_call_id = None;
            if let Some(last) = out.last_mut() {
                if last.role == "user"
                    && last.tool_call_id.is_none()
                    && last.content.starts_with("[Tool: ")
                {
                    last.content.push_str(&message.content);
                    continue;
                }
            }
        }
        out.push(message);
    }
    out
}

/// Make every call id name one call, with one result.
///
/// A provider refuses the whole request over a repeated id («Duplicate
/// function_call_output for call_id …»), and the history goes out again on every
/// turn, so one repetition ended the session for good. Wherever it came from:
///
/// - an id a second call already uses gets a suffix, and so does that call's
///   result (the first result answers the first call, the second the second);
/// - a result left over once its call has one is joined to it.
///
/// Deterministic, and a history with nothing repeated comes out untouched: the
/// provider caches these bytes.
fn one_result_per_call(
    messages: Vec<blazer_common::llm::ChatMessage>,
) -> Vec<blazer_common::llm::ChatMessage> {
    /// One call of the reply being read.
    struct Slot {
        given: String,
        name: String,
        /// Where its result went.
        result: Option<usize>,
    }
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    // How many suffixes an id has taken, so a model that says `call_0` every
    // time does not count from the start on each call.
    let mut repeats: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out: Vec<blazer_common::llm::ChatMessage> = Vec::with_capacity(messages.len());
    let mut messages = messages.into_iter().peekable();
    while let Some(mut message) = messages.next() {
        let mut slots: Vec<Slot> = Vec::new();
        for call in message.tool_calls.iter_mut().flatten() {
            let given = call.id.clone();
            while !used.insert(call.id.clone()) {
                let n = repeats.entry(given.clone()).or_insert(1);
                *n += 1;
                call.id = format!("{given}_r{n}");
            }
            slots.push(Slot {
                given,
                name: call.id.clone(),
                result: None,
            });
        }
        out.push(message);
        if slots.is_empty() {
            continue;
        }
        while let Some(mut result) = messages.next_if(|message| message.role == "tool") {
            let given = result.tool_call_id.clone().unwrap_or_default();
            if let Some(slot) = slots
                .iter_mut()
                .find(|slot| slot.given == given && slot.result.is_none())
            {
                slot.result = Some(out.len());
                result.tool_call_id = Some(slot.name.clone());
                out.push(result);
                continue;
            }
            match slots.iter().rev().find(|slot| slot.given == given) {
                Some(Slot {
                    result: Some(at), ..
                }) => {
                    tracing::warn!(call_id = %given, "a second result for one call; joined to the first");
                    let kept = &mut out[*at];
                    if !kept.content.contains(&result.content) {
                        kept.content.push('\n');
                        kept.content.push_str(&result.content);
                    }
                    kept.images.append(&mut result.images);
                }
                // No such call in this reply: the pair repair deals with it.
                _ => out.push(result),
            }
        }
    }
    out
}

/// Drop what a turn left half-written at the end of the history.
///
/// A `/rewind` can land in the middle of a turn: the person aims at the
/// sentence they answered, and a turn is several steps. What is left then ends
/// with a call whose result never came, or with a result whose call is gone —
/// a request a provider refuses outright, which is the very failure the cut
/// was meant to fix. The last complete message is where such a history ends.
pub(super) fn trim_unfinished_tail(messages: &mut Vec<blazer_common::llm::ChatMessage>) {
    loop {
        match messages.last() {
            Some(last) if last.role == "tool" => {
                messages.pop();
            }
            Some(last) if last.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty()) => {
                messages.pop();
            }
            _ => break,
        }
    }
}

/// Keep native call/result pairs whole. Trimming a long history can drop an
/// assistant message with calls but keep its results, or the reverse, and a
/// provider refuses a `tool` message with no call before it. Any pair that is
/// not whole is written back in the text form instead.
pub(super) fn repair_native_pairs(
    messages: Vec<blazer_common::llm::ChatMessage>,
) -> Vec<blazer_common::llm::ChatMessage> {
    let messages = one_result_per_call(messages);
    let n = messages.len();
    let mut keep_native = vec![true; n];
    let mut i = 0;
    while i < n {
        let ids: Vec<String> = messages[i]
            .tool_calls
            .as_ref()
            .map(|calls| calls.iter().map(|c| c.id.clone()).collect())
            .unwrap_or_default();
        if !ids.is_empty() {
            let mut j = i + 1;
            let mut answered = Vec::new();
            while j < n && messages[j].role == "tool" {
                answered.push(messages[j].tool_call_id.clone().unwrap_or_default());
                j += 1;
            }
            let whole = ids.iter().all(|id| answered.contains(id))
                && answered.iter().all(|id| ids.contains(id));
            if !whole {
                for flag in keep_native.iter_mut().take(j).skip(i) {
                    *flag = false;
                }
            }
            i = j;
            continue;
        }
        if messages[i].role == "tool" {
            // A result whose call is not right before it.
            keep_native[i] = false;
        }
        i += 1;
    }
    let mut out = Vec::with_capacity(n);
    let mut pending: Vec<blazer_common::llm::ChatMessage> = Vec::new();
    for (message, native) in messages.into_iter().zip(keep_native) {
        if native {
            out.extend(text_protocol_view(std::mem::take(&mut pending)));
            out.push(message);
        } else {
            pending.push(message);
        }
    }
    out.extend(text_protocol_view(pending));
    out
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
    allowed_tools: &[crate::tools::ToolType],
) -> String {
    if calls.is_empty() {
        return spoken.to_string();
    }
    let mut rendered = crate::tools::parser::strip_tool_markup(spoken, allowed_tools);
    // A call that could not be read stays out: written back as the model's own
    // call, its broken fragment came back escaped and was copied one level
    // deeper each round. Its result already quotes the fragment, once.
    for call in calls
        .iter()
        .filter(|call| call.name != crate::tools::parser::INVALID_TOOL_NAME)
    {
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
    // `base: explore` means nothing to a model that has to choose between two
    // profiles; the builtin agent type it extends does, in its own words, and
    // that table is already here. Nothing extra to write on disk, nothing extra
    // to keep in sync.
    let builtin = crate::agent_profile::builtin_agent_definitions();
    let mut lines = vec!["\n\n---\nAvailable agent profiles (from user config):".to_string()];
    for (name, profile) in profiles {
        let provider = profile.provider.as_deref().unwrap_or("default provider");
        let mut facts = vec![
            format!("base: {}", profile.base),
            format!("provider: {provider}"),
        ];
        if let Some(model) = profile.model.as_deref() {
            facts.push(format!("model: {model}"));
        }
        // Usually the whole reason the same model appears twice under two keys.
        if let Some(effort) = profile
            .generation
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|effort| !effort.is_empty())
        {
            facts.push(format!("effort: {effort}"));
        }
        // What the person wrote beats what the type says, and the label they
        // see in `/agents` is the one worth quoting. The builtin description
        // stays as the fallback: a profile with nothing written on it still
        // says what it does.
        let written = profile
            .description
            .as_deref()
            .map(str::trim)
            .filter(|description| !description.is_empty());
        let generic = builtin
            .get(&profile.base)
            .map(|definition| definition.description.trim().trim_end_matches('.'))
            .filter(|description| !description.is_empty());
        let label = profile
            .name
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty());
        let purpose = match (label, written) {
            (Some(label), Some(written)) => Some(format!("{label}: {written}")),
            (Some(label), None) => generic.map(|generic| format!("{label}: {generic}")),
            (None, Some(written)) => Some(written.to_string()),
            (None, None) => generic.map(str::to_string),
        };
        lines.push(match purpose {
            Some(purpose) => format!("- {name} ({}) — {purpose}", facts.join(", ")),
            None => format!("- {name} ({})", facts.join(", ")),
        });
    }
    lines.push(
        "\nPick one with the `profile` field of sub_agent or swarm_spawn; omit it to use the \
         default provider. These are the only profiles configured — use these names, never \
         invent one."
            .to_string(),
    );
    lines.join("\n")
}

/// Where a worker can be put, in one line: each provider this machine has and
/// the model it runs when nobody names another.
///
/// The coordinator can already name a `profile`; without this it could not
/// name a provider and model it was never told about, and `agent_models` — the
/// MCP's answer — does not exist inside a TUI turn. The whole catalogue is
/// hundreds of ids on every request, so the models stay out: the refusal does
/// list them (see `check_spawn_target`), which is the cheap way to ask.
pub(super) fn build_spawn_provider_listing(
    providers: &std::collections::HashMap<String, blazer_common::llm::ProviderConfig>,
) -> String {
    if providers.is_empty() {
        return String::new();
    }
    // Sorted, because this rides the head of the prompt and is cached: the
    // same config must render the same bytes.
    let mut ids: Vec<&String> = providers.keys().collect();
    ids.sort();
    let lines: Vec<String> = ids
        .into_iter()
        .map(|id| {
            let model = providers[id]
                .model_name
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty());
            match model {
                Some(model) => format!("{id} → {model}"),
                None => id.to_string(),
            }
        })
        .collect();
    format!(
        "\n\n---\nWhere a worker can run (provider → its default model): {}.\n\
         Pass `provider` and `model` to sub_agent (or to a swarm_spawn member) to put a worker on \
         another model — one of these, or any other model that provider serves, by id — plus \
         `effort`/`reasoning_effort` when that model takes one. `list_models` finds the pair from \
         what the person said. A name this machine does not have is refused with the list of what \
         it does: the refusal is the cheap way to ask.",
        lines.join(", ")
    )
}

// =============================================================================
// Injection parsing helpers
// =============================================================================

/// The line that says where a report came from when the turn ended on a tool
/// call: the text the child wrote just before it is then the only thing it ever
/// said, and delivering it marked is better than an empty card (lote 226).
pub(super) const REPORT_BEFORE_THE_LAST_TOOL: &str =
    "[the sub-agent ended on a tool call; this is the text it wrote just before it]";

/// The report a child that finished leaves behind.
///
/// Its final answer, or — when the turn ended on a tool call and there is no
/// final answer — the text it wrote just before that call, marked so the
/// coordinator knows it is not quite the closing word. An empty card with a
/// tick on it is not a report (lote 226).
pub(super) fn report_of_a_finished_turn(
    last_msg: &mut String,
    said_before_the_last_tool: &mut String,
) -> String {
    let answer = std::mem::take(last_msg);
    if !answer.trim().is_empty() {
        return answer;
    }
    let said = std::mem::take(said_before_the_last_tool);
    if said.trim().is_empty() {
        answer
    } else {
        format!("{REPORT_BEFORE_THE_LAST_TOOL}\n{said}")
    }
}

/// Fold one sub-agent event into the running result accumulator.
///
/// Streamed `ResponseChunk`s are ACCUMULATED. The previous code did
/// `last_msg = text` per chunk, so the captured result was only the LAST streamed
/// token — usually the final "." — which is why blocking/async/swarm sub-agents
/// all came back as ".". A tool call resets the accumulator, so the captured
/// result is the sub-agent's final answer (the text after its last tool), not the
/// whole transcript — and what it had written is kept in `before_the_last_tool`,
/// because a turn can end ON that tool call with nothing else said (lote 226).
/// Returns `Some(err)` when the caller should stop.
pub(super) fn fold_subagent_result(
    acc: &mut String,
    before_the_last_tool: &mut String,
    msg: &AgentMessage,
) -> Option<String> {
    match msg {
        AgentMessage::ResponseChunk(text) => {
            acc.push_str(text);
            None
        }
        AgentMessage::ToolRequest { .. } => {
            // Text before a tool call is interim reasoning; the final answer is
            // whatever the agent says after its last tool. Reset to keep that,
            // keeping the block in case this call is the last thing the turn
            // does.
            let said = acc.trim().to_string();
            acc.clear();
            if !said.is_empty() {
                *before_the_last_tool = said;
            }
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

/// Wait for a blocking child to answer, or for the turn that asked for it to
/// stop.
///
/// A `sub_agent` call is a wait like `wait_task`'s: the child's turn can take
/// minutes. The stop ends the wait AND the child — a child left running with
/// nobody reading it is work nobody will ever see — and answers `true`, so the
/// caller can close the call without a result (`lote 179`, the 10-12 report).
pub(super) async fn wait_for_a_blocking_child(
    child_rx: &mut tokio::sync::mpsc::Receiver<AgentMessage>,
    bridge_tx: Option<&tokio::sync::mpsc::UnboundedSender<(String, AgentMessage)>>,
    session_id: &str,
    stop: &tokio_util::sync::CancellationToken,
    child: &tokio_util::sync::CancellationToken,
    last_msg: &mut String,
) -> bool {
    // Lote 226 — what the child wrote before its last tool call, in case the
    // turn ends there: an empty card is not a report.
    let mut said_before_the_last_tool = String::new();
    loop {
        tokio::select! {
            // The person's stop comes first: an answer that landed at the same
            // moment must not be read as one they are waiting for.
            biased;
            _ = stop.cancelled() => {
                child.cancel();
                return true;
            }
            message = child_rx.recv() => {
                let Some(message) = message else {
                    return false;
                };
                if let Some(tx) = bridge_tx {
                    let _ = tx.send((session_id.to_string(), message.clone()));
                }
                if let Some(failure) =
                    fold_subagent_result(last_msg, &mut said_before_the_last_tool, &message)
                {
                    *last_msg = failure;
                    return false;
                }
                if matches!(message, AgentMessage::ResponseComplete { .. }) {
                    *last_msg =
                        report_of_a_finished_turn(last_msg, &mut said_before_the_last_tool);
                }
            }
        }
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

    /// 3-12: «puedo elegir el modelo de un subagente mediante un perfil, pero
    /// Blazer no me dice qué perfiles tienes configurados».
    ///
    /// An id and a base name answer neither half of the question. The base is
    /// what a profile DOES (its builtin description says so in its own words),
    /// and the effort is usually the whole reason the same model appears twice
    /// under two keys.
    #[test]
    fn the_profile_listing_says_what_each_profile_is_for() {
        let mut profiles: BTreeMap<String, crate::UserAgentProfile> = BTreeMap::new();
        profiles.insert(
            "rebusca".into(),
            crate::UserAgentProfile {
                base: "explore".into(),
                provider: Some("chatgpt".into()),
                model: Some("gpt-6.2-sol".into()),
                generation: crate::GenerationConfig {
                    reasoning_effort: Some("low".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let listing = build_profile_listing(&profiles);
        assert!(
            listing.contains("read-only"),
            "the base has to say what the profile is for: {listing}"
        );
        assert!(
            listing.contains("effort: low"),
            "the effort is half of why this profile exists: {listing}"
        );
    }

    /// The person's own words beat the type's generic ones, and the label the
    /// person sees in `/agents` is the one the agent should quote back.
    ///
    /// `/agents` writes `name` and `description` into `[agents.<id>]`; the core
    /// struct dropped both on the floor, so the only thing the agent could say
    /// about a profile was its bare key. That is the other half of «no me dice
    /// qué perfiles tienes»: it could say the keys and nothing about them.
    #[test]
    fn the_profile_listing_quotes_the_persons_name_and_description() {
        let mut profiles: BTreeMap<String, crate::UserAgentProfile> = BTreeMap::new();
        profiles.insert(
            "oraculo".into(),
            crate::UserAgentProfile {
                base: "plan".into(),
                name: Some("  Oráculo  ".into()),
                description: Some("answers the hard questions about the cache".into()),
                ..Default::default()
            },
        );
        let listing = build_profile_listing(&profiles);
        assert!(
            listing.contains("Oráculo: answers the hard questions about the cache"),
            "the description and the label must reach the agent, trimmed: {listing}"
        );
        // The base's generic description is the fallback, not a second line.
        assert!(
            !listing.contains("Read-only planning agent"),
            "the person's own words replace the type's, they do not pile up: {listing}"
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

    #[test]
    fn a_native_call_name_with_markup_glued_on_is_repaired() {
        // Live, 2026-11-02 (MiMo on PrimaLabs, web): the provider parsed the
        // model's tokens into a call named "web_search</parameter>\n</invoke"
        // and it was dropped, so the search never ran.
        let calls = vec![blazer_common::llm::NativeToolCall {
            id: "c1".into(),
            name: "web_search</parameter>\n</invoke".into(),
            arguments: serde_json::json!({"query": "AZOM license"}),
        }];
        let allowed = filter_native_calls(&calls, &[crate::tools::ToolType::WebSearch]);
        assert_eq!(allowed.len(), 1);
        assert_eq!(allowed[0].name, "web_search");
        assert_eq!(allowed[0].id, "c1");
    }

    /// The per-call log line names what the host refused, because a dropped
    /// call is a model that DID ask for something. The size of the batch and
    /// the repair are the same as `filter_native_calls`.
    #[test]
    fn the_detailed_filter_keeps_the_names_it_refused() {
        let calls = vec![
            blazer_common::llm::NativeToolCall {
                id: "c1".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a"}),
            },
            blazer_common::llm::NativeToolCall {
                id: "c2".into(),
                name: "delete_everything".into(),
                arguments: serde_json::json!({}),
            },
        ];
        let filtered = filter_native_calls_detailed(&calls, &[crate::tools::ToolType::ReadFile]);
        assert_eq!(filtered.kept.len(), 1);
        assert_eq!(filtered.kept[0].id, "c1");
        assert_eq!(filtered.dropped, vec!["delete_everything".to_string()]);
    }

    /// Lote 244, live 2026-12-17 (web chat, session 39a5f885): the model called
    /// generate_image natively after tool_search had described it, and the
    /// turn ended with no approval card — the server log shows the call
    /// dropped here, «not in prompt allowlist». The allowlist a web-chat turn
    /// runs with is the server's manifest passed through
    /// `prompt_tools_from_host_manifest_for`; this test derives it the same
    /// way and asserts the call is KEPT, so it reaches the gate
    /// (`always_requires_approval`) and the card can ask. It failed while the
    /// web mirror in `should_expose_in_prompt` lacked the generation tools.
    #[test]
    fn a_web_chat_native_call_to_generate_image_reaches_the_gate() {
        let available = ["read_file", "tool_search", "generate_image"]
            .iter()
            .map(|id| serde_json::json!({ "id": id }))
            .collect::<Vec<_>>();
        let manifest = serde_json::json!({
            "runtime": { "surface": "web", "workload": "chat" },
            "tools": { "available": available },
        })
        .to_string();
        let allowlist = crate::tools::system_prompt::prompt_tools_from_host_manifest_for(
            Some(&manifest),
            &blazer_common::connectors::ConnectorsConfig::default(),
            crate::tools::SessionTools::CLOSED,
        );
        let calls = vec![blazer_common::llm::NativeToolCall {
            id: "c1".into(),
            name: "generate_image".into(),
            arguments: serde_json::json!({
                "prompt": "a fox",
                "output_path": "scratch/fox.png"
            }),
        }];
        let filtered = filter_native_calls_detailed(&calls, &allowlist);
        assert_eq!(
            filtered.kept.len(),
            1,
            "the call must reach the approval gate, not be dropped (allowlist: {allowlist:?})"
        );
        assert!(filtered.dropped.is_empty());
    }

    /// The shape GLM 5.3 Flash (served by the Mistral API) sent in text mode,
    /// verbatim from the wire log of 2026-12-06 (lote 117):
    ///
    /// ```text
    /// {"function":{"name":"{\"name\": \"tool_search\", \"arguments\":
    ///   {\"query\": \"open url browser web page fetch\"}}","arguments":"{}"}}
    /// ```
    ///
    /// The model wrote the text-protocol call; the provider read the model's
    /// own tool tokens and put the whole JSON object in `name`, with
    /// `arguments` empty. The host refused it as "a name that is not a tool",
    /// and the turn ended with no answer and nothing run.
    #[test]
    fn a_text_protocol_call_that_arrived_in_the_name_field_is_repaired() {
        let calls = vec![blazer_common::llm::NativeToolCall {
            id: "c1".into(),
            name: r#"{"name": "tool_search", "arguments": {"query": "open url browser web page fetch"}}"#
                .into(),
            arguments: serde_json::json!({}),
        }];
        let filtered =
            filter_native_calls_detailed(&calls, &[crate::tools::ToolType::ToolSearch]);
        assert_eq!(filtered.kept.len(), 1, "the call the model made must run");
        assert_eq!(filtered.kept[0].name, "tool_search");
        assert_eq!(
            filtered.kept[0].arguments,
            serde_json::json!({"query": "open url browser web page fetch"})
        );
        assert!(filtered.dropped.is_empty());
    }

    /// A name that is JSON is not automatically a call: the name it carries
    /// still has to be a tool offered this turn, or the host would invent one
    /// from whatever the model wrote.
    #[test]
    fn a_json_name_that_names_no_offered_tool_is_still_refused() {
        let calls = vec![blazer_common::llm::NativeToolCall {
            id: "c1".into(),
            name: r#"{"name": "delete_everything", "arguments": {}}"#.into(),
            arguments: serde_json::json!({}),
        }];
        let filtered = filter_native_calls_detailed(&calls, &[crate::tools::ToolType::ReadFile]);
        assert!(filtered.kept.is_empty());
        assert_eq!(filtered.dropped, vec!["delete_everything".to_string()]);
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

    // 2026-10-20 and 10-27, MiMo on the web: a broken call was stored as the
    // model's own call to `__invalid_tool_call`, its fragment escaped inside
    // the arguments twice. Next round MiMo copied that, one escape deeper,
    // until the same line repeated 40 times and the turn was stopped.
    #[test]
    fn a_call_that_could_not_be_read_is_not_written_back_as_the_models_own() {
        let spoken = "Leo los documentos.\n<tool_call><function=workspace_exec\", \"arguments\": {\"command\": \"cat README.md\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, crate::tools::parser::INVALID_TOOL_NAME);
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
        assert!(!canonical.contains("__invalid_tool_call"), "{canonical}");
        assert!(!canonical.contains("function="), "{canonical}");
        assert!(canonical.starts_with("Leo los documentos."), "{canonical}");
    }

    #[test]
    fn canonical_text_response_rewrites_a_doubly_opened_tool_call() {
        let spoken = "Lo miro.\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]),
            "Lo miro.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
        );
    }

    #[test]
    fn canonical_text_response_rewrites_a_triply_opened_tool_call() {
        let spoken = "<tool_call>\n<tool_call>\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        assert_eq!(
            canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]),
            "<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
        );
    }

    #[test]
    fn canonical_text_response_keeps_the_prose_written_before_the_call() {
        let spoken = "Primero reviso el índice.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}</tool_call>";
        let calls = bash_calls(spoken);
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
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
            canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]),
            "ahora el otro<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call><tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"pwd\"}}</tool_call>"
        );
    }

    /// No parsed call means no reconstruction: a plain answer is stored exactly
    /// as the model wrote it, markup and all.
    #[test]
    fn canonical_text_response_leaves_a_callless_reply_alone() {
        let spoken = "No hace falta ninguna herramienta.";
        assert_eq!(canonical_text_response(spoken, &[], &[crate::tools::ToolType::Bash]), spoken);
    }

    /// A lone opening tag is what the model degenerated into: the parser reads
    /// it as a truncated call, so the canonical text must not carry it.
    #[test]
    fn canonical_text_response_drops_loose_tags() {
        let spoken =
            "Listo<tool_call><tool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1);
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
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
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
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
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
        assert!(
            canonical.contains("```\n<tool_call>{\"name\": \"bash\"}</tool_call>\n```"),
            "the example survives: {canonical:?}"
        );
        assert_reparses_to(&canonical, &calls);
    }

    /// Mistral ate the `<` of the opening tag (17-12-2026, mistral-5-flash):
    /// the call ran through the safety net, and the canonical text must not
    /// keep the headless remainder next to the rendered block — persisted and
    /// re-sent, it would reparse into a SECOND call of the same tool.
    #[test]
    fn canonical_text_response_rewrites_a_headless_call() {
        let spoken = "Lo miro.\ntool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}";
        let calls = bash_calls(spoken);
        assert_eq!(calls.len(), 1, "the safety net reads the mark: {calls:?}");
        let canonical = canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]);
        assert_eq!(
            canonical,
            "Lo miro.\n<tool_call>{\"name\": \"bash\", \"arguments\": {\"command\":\"ls\"}}</tool_call>"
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
            assert_reparses_to(
                &canonical_text_response(spoken, &calls, &[crate::tools::ToolType::Bash]),
                &calls,
            );
        }
    }

    fn native_call(id: &str) -> blazer_common::llm::NativeToolCall {
        blazer_common::llm::NativeToolCall {
            id: id.into(),
            name: "read_file".into(),
            arguments: serde_json::json!({"path": "a.md"}),
        }
    }

    #[test]
    fn text_view_writes_native_calls_back_as_text() {
        use blazer_common::llm::ChatMessage;
        let view = text_protocol_view(vec![
            ChatMessage::assistant_tool_calls("Leo.", vec![native_call("c1"), native_call("c2")]),
            ChatMessage::tool_result("c1", "[Tool: read_file]\nuno\n\n"),
            ChatMessage::tool_result("c2", "[Tool: read_file]\ndos\n\n"),
        ]);
        assert_eq!(view.len(), 2, "the two results merge into one user message");
        assert!(view[0].tool_calls.is_none());
        assert_eq!(view[0].content.matches("<tool_call>").count(), 2);
        assert_eq!(view[1].role, "user");
        assert!(view[1].content.contains("uno") && view[1].content.contains("dos"));
    }

    /// Lote 175 — a `/rewind` can land in the middle of a turn (a mid-turn
    /// annotation is a message the picker offers). What is left must be a
    /// history a provider accepts: no call without its result, no result
    /// without its call.
    #[test]
    fn a_cut_in_the_middle_of_a_turn_leaves_no_call_without_an_answer() {
        use blazer_common::llm::ChatMessage;
        let mut history = vec![
            ChatMessage::text("user", "hola"),
            ChatMessage::assistant_tool_calls("", vec![native_call("c1")]),
            ChatMessage::tool_result("c1", "[Tool: read_file]\nuno\n\n"),
            ChatMessage::text("assistant", "ya está"),
            ChatMessage::assistant_tool_calls("leo otro", vec![native_call("c2")]),
        ];
        trim_unfinished_tail(&mut history);
        assert_eq!(history.len(), 4, "the half-written step is gone");
        assert_eq!(history.last().map(|m| m.content.as_str()), Some("ya está"));
        assert!(history
            .last()
            .is_some_and(|m| m.tool_calls.is_none()), "and it carries no call");

        // A result whose call never made it in goes too.
        let mut orphan = vec![
            ChatMessage::text("user", "hola"),
            ChatMessage::tool_result("perdida", "[Tool: read_file]\nx\n\n"),
        ];
        trim_unfinished_tail(&mut orphan);
        assert_eq!(orphan.len(), 1);
    }

    #[test]
    fn a_result_whose_call_was_trimmed_away_goes_back_to_text() {
        use blazer_common::llm::ChatMessage;
        let repaired = repair_native_pairs(vec![
            ChatMessage::text("user", "hola"),
            ChatMessage::tool_result("perdida", "[Tool: read_file]\nhuérfano\n\n"),
            ChatMessage::assistant_tool_calls("", vec![native_call("ok")]),
            ChatMessage::tool_result("ok", "[Tool: read_file]\nbien\n\n"),
        ]);
        assert_eq!(repaired[1].role, "user", "the orphan became text");
        assert!(repaired[1].tool_call_id.is_none());
        assert!(
            repaired[2].tool_calls.is_some(),
            "the whole pair stays native"
        );
        assert_eq!(repaired[3].role, "tool");
    }

    /// What every provider asks of a native history, whatever went in: an id
    /// names one call, and that call has one result, right after it.
    fn assert_one_result_per_call(messages: &[blazer_common::llm::ChatMessage]) {
        let mut seen = std::collections::HashSet::new();
        let mut waiting: Vec<String> = Vec::new();
        for message in messages {
            if message.role == "tool" {
                let id = message.tool_call_id.clone().expect("a result names its call");
                let at = waiting
                    .iter()
                    .position(|call| *call == id)
                    .unwrap_or_else(|| panic!("a second or orphan result for {id}"));
                waiting.remove(at);
                continue;
            }
            assert!(waiting.is_empty(), "calls without a result: {waiting:?}");
            for call in message.tool_calls.iter().flatten() {
                assert!(seen.insert(call.id.clone()), "{} names two calls", call.id);
                waiting.push(call.id.clone());
            }
        }
        assert!(waiting.is_empty(), "calls without a result: {waiting:?}");
    }

    /// Two results for one call: the provider refuses the whole history, and
    /// since the history is sent again on every turn the session was dead
    /// (10-12, «Duplicate function_call_output»). They travel as one.
    #[test]
    fn two_results_for_one_call_travel_as_one() {
        use blazer_common::llm::ChatMessage;
        let repaired = repair_native_pairs(vec![
            ChatMessage::assistant_tool_calls("", vec![native_call("c1"), native_call("c2")]),
            ChatMessage::tool_result("c1", "uno"),
            ChatMessage::tool_result("c2", "dos"),
            ChatMessage::tool_result("c2", "dos"),
            ChatMessage::tool_result("c1", "otra cosa"),
            ChatMessage::text("user", "sigue"),
        ]);
        assert_one_result_per_call(&repaired);
        assert_eq!(repaired.len(), 4);
        assert!(repaired[0].tool_calls.is_some(), "the pair stays native");
        assert!(
            repaired[1].content.contains("uno") && repaired[1].content.contains("otra cosa"),
            "nothing a tool said is lost: {}",
            repaired[1].content
        );
        assert_eq!(repaired[2].content, "dos", "the same result is not said twice");
    }

    /// The same id on two calls, in one reply or in two: each call keeps its own
    /// result under a name of its own, the same on every request.
    #[test]
    fn an_id_used_twice_names_two_calls_apart() {
        use blazer_common::llm::ChatMessage;
        let history = vec![
            ChatMessage::assistant_tool_calls("", vec![native_call("c1"), native_call("c1")]),
            ChatMessage::tool_result("c1", "uno"),
            ChatMessage::tool_result("c1", "dos"),
            ChatMessage::assistant_tool_calls("", vec![native_call("c1")]),
            ChatMessage::tool_result("c1", "tres"),
        ];
        let repaired = repair_native_pairs(history.clone());
        assert_one_result_per_call(&repaired);
        let said: Vec<&str> = repaired
            .iter()
            .filter(|message| message.role == "tool")
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(said, ["uno", "dos", "tres"]);
        assert_eq!(
            repaired[0].tool_calls.as_ref().unwrap()[0].id,
            "c1",
            "the first keeps the id the provider gave it"
        );
        let bytes = |messages: &[ChatMessage]| serde_json::to_string(messages).unwrap();
        assert_eq!(
            bytes(&repair_native_pairs(history)),
            bytes(&repaired),
            "a cached prefix is bytes"
        );
        assert_eq!(bytes(&repair_native_pairs(repaired.clone())), bytes(&repaired));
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

    /// A blocking `sub_agent` waited on a child that may take minutes, and the
    /// stop could not reach the wait: the parent's turn outlived the person's
    /// Esc. The wait now ends with the token, and the child with it — a child
    /// left running is work nobody will read.
    #[tokio::test]
    async fn a_blocking_child_wait_ends_with_the_turn() {
        let (child_tx, mut child_rx) = tokio::sync::mpsc::channel::<AgentMessage>(8);
        // The child holds its channel open and says nothing: a turn in flight.
        let _open = child_tx;
        let stop = tokio_util::sync::CancellationToken::new();
        let child = tokio_util::sync::CancellationToken::new();
        let (trigger, child_seen) = (stop.clone(), child.clone());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let mut said = String::new();
        let stopped = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wait_for_a_blocking_child(&mut child_rx, None, "child-1", &stop, &child, &mut said),
        )
        .await
        .expect("the stop has to end the wait");
        assert!(stopped, "the stop is what ended it");
        assert!(
            child_seen.is_cancelled(),
            "the child is told too, so nothing keeps running behind the stop"
        );
    }
}
