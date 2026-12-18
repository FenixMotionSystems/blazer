use blazer_common::tools::ToolType;

/// A parsed tool call request from the model's output.
#[derive(Debug, Clone)]
pub struct ToolCallRequest {
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Parses Hermes-style tool calls from model output.
///
/// Format expected:
/// <tool_call>{"name": "read_file", "arguments": {"path": "src/main.rs"}}</tool_call>
///
/// Two structural guards protect against illustrative examples the model
/// writes when explaining its own tool-call format (e.g. a self-referential
/// question about how the agent works) being mistaken for a real
/// invocation:
///   - a `<tool_call>` found inside an unclosed markdown ``` fence is
///     treated as literal text, never executed — genuine calls are never
///     fenced by the model, only documentation examples are;
///   - a parsed call whose `name` isn't in `allowed_tools` (the tools
///     actually offered to the model this turn) is dropped instead of
///     executed, since a real call can only ever name an offered tool.
/// The arguments of a call, whichever envelope the model reached for.
///
/// The documented shape is `{"name": …, "arguments": {…}}`, and when that is
/// what arrived it is taken exactly as written — a model that got it right must
/// not have stray keys merged in behind its back.
///
/// But one that put the fields at the top level has still said precisely what
/// it wants. Handing the tool an empty object throws that away and answers with
/// a missing-field error, which names the wrong problem: seen on 2026-08-20, a
/// `plan_write` whose `content` sat outside `arguments` was told it was missing
/// a `title`, and the model spent its next turn repairing the field we had
/// pointed at instead of the envelope that was actually wrong.
fn arguments_from(val: &serde_json::Value, name_key: &str) -> serde_json::Value {
    if let Some(args) = val.get("arguments") {
        return args.clone();
    }
    let Some(obj) = val.as_object() else {
        return serde_json::Value::Object(Default::default());
    };
    // The name addresses the call; everything beside it was meant for the tool.
    serde_json::Value::Object(
        obj.iter()
            .filter(|(key, _)| key.as_str() != name_key)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )
}

/// The keys a model reaches for when it names a tool call.
///
/// `name` is the documented one, and the only one a well-formed call needs.
/// The rest are what actually turned up in transcripts: on 2026-08-22 a search
/// run stopped mid-sentence because the model wrote `"command": "web_search"`,
/// the name came back empty, and a call that had said exactly what it wanted
/// was dropped without a word to anyone.
const NAME_KEYS: [&str; 5] = ["name", "tool_name", "tool", "command", "function"];

/// The name a call addresses, and the arguments meant for it.
///
/// `None` when no key names a tool — the call cannot be acted on, and the
/// caller must say so rather than let it vanish.
fn name_and_arguments(val: &serde_json::Value) -> Option<(String, serde_json::Value)> {
    let obj = val.as_object()?;
    let (key, name) = NAME_KEYS.iter().find_map(|key| {
        let name = obj.get(*key)?.as_str()?.trim();
        (!name.is_empty()).then(|| (*key, name.to_string()))
    })?;
    if key != "name" {
        tracing::debug!(name_key = key, name = %name, "tool_call named by an alias key");
    }
    Some((name, arguments_from(val, key)))
}

/// A `<tool_call>` block that yielded nothing usable.
///
/// Dropping it is what ends a run in silence: the turn finishes with no calls,
/// takes the natural-stop path, and the last thing anyone sees is the model
/// announcing what it is about to look up. On 2026-08-22 a research run died
/// exactly there, having opened a call without its brace — the GPU went quiet
/// mid-question and nothing on screen said why.
///
/// Routing it to [`INVALID_TOOL_NAME`] keeps the turn alive and puts the
/// malformation where it can be read instead of guessed at.
fn malformed_call(raw: &str) -> ToolCallRequest {
    tracing::warn!(
        raw_head = %log_head_fragment(raw, 240),
        "tool_call block yielded no usable call; answering with an error"
    );
    ToolCallRequest {
        name: INVALID_TOOL_NAME.to_string(),
        // The row a person sees carries the fragment that failed; the sentence
        // explaining how to fix it belongs in the result, not the arguments.
        // Rendering the whole explanation as the call's arguments made the row
        // a wall of escaped JSON where the useful part — what the model
        // actually wrote — was pushed off the end.
        arguments: serde_json::json!({
            "tool": "(malformed tool_call)",
            "wrote": log_head_fragment(raw, 240),
            "error": format!(
                "That tool call could not be read. A call must be one complete JSON object of \
                 the form {{\"name\": \"…\", \"arguments\": {{…}}}}, inside a single \
                 <tool_call> block. Write it again. What arrived was: {}",
                log_head_fragment(raw, 240)
            ),
        }),
    }
}

/// A model that opens twice has written markup, not payload: the second tag is
/// skipped before the payload is read. `strip_tool_markup` runs the same skip
/// so both agree on where a span begins. Mirrors the loop that used to live
/// inside `parse_tool_calls`.
fn skip_repeated_opens(mut after_open: &str) -> &str {
    loop {
        let trimmed = after_open.trim_start();
        match find_next_tool_open(trimmed) {
            Some((0, len)) => after_open = &trimmed[len..],
            _ => break,
        }
    }
    after_open
}

/// Byte position just after the `)` that closes a `<function=name(…)` call,
/// counting nested parentheses and ignoring those inside JSON strings.
fn function_call_paren_end(slice: &str) -> Option<usize> {
    let open = slice.find('(')?;
    let bytes = slice.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, byte) in bytes.iter().enumerate().skip(open) {
        if in_string {
            match byte {
                b'\\' if !escaped => escaped = true,
                b'"' if !escaped => in_string = false,
                _ => escaped = false,
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Every bare `<function=name(…)` call in `text`, in order. Only the exact
/// marker starts a call; prose that mentions the word does not.
fn parse_bare_function_calls(text: &str, allowed_tools: &[ToolType]) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut from = 0;
    while let Some(relative) = text[from..].find("<function=") {
        let at = from + relative;
        let rest = &text[at..];
        let end = function_call_paren_end(rest).unwrap_or(rest.len());
        match parse_xml_tool_call(&rest[..end]) {
            Some((name, args)) => calls.push(resolve_call(name, args, allowed_tools)),
            None => calls.push(malformed_call(&rest[..end])),
        }
        from = at + end.max(1);
    }
    calls
}

/// The next `tool_call>`-style mark with no `<` in front of its name: the
/// shape a reply is left in when the model eats the opening angle bracket.
/// Returns the mark's byte position and length.
fn find_bare_mark(text: &str) -> Option<(usize, usize)> {
    TOOL_TAG_NAMES
        .iter()
        .filter_map(|name| {
            let needle = format!("{name}>");
            text.find(&needle).map(|at| (at, needle.len()))
        })
        .min_by_key(|(at, _)| *at)
}

/// A call whose opening tag lost its `<`. Mistral eats part of the marker
/// (17-12-2026, mistral-5-flash): the reply arrives as `tool_call>{"name": …}`
/// with `finish_reason: "tool_calls"`, no well-formed tag anywhere, and the
/// turn ended as if the model had finished. The net reads the mark as a call
/// only when every guard holds, so prose that merely shows the format is
/// never executed:
///
///   - the mark sits at a line start or glued directly to the punctuation
///     before it — a mark separated by a space or inside a word
///     (`get_tool_call>`) is prose mentioning the mark, never a call;
///   - it is outside any code fence;
///   - the JSON that follows is one complete, valid object naming a tool
///     offered this turn;
///   - nothing but whitespace and an optional close tag follows it: the mark
///     is the last thing the model wrote, which is what separates a call it
///     finished emitting from prose that goes on discussing the format.
///
/// Each accepted mark comes back as (start, end, call), from the mark through
/// its JSON object and any close tag. `strip_tool_markup` cuts exactly these
/// spans, so the text a person sees never keeps the remainder of a call that
/// ran.
fn headless_call_spans(
    text: &str,
    allowed_tools: &[ToolType],
) -> Vec<(usize, usize, ToolCallRequest)> {
    let mut candidates: Vec<(usize, usize, ToolCallRequest)> = Vec::new();
    let mut from = 0;
    while let Some((rel, mark_len)) = find_bare_mark(&text[from..]) {
        let at = from + rel;
        from = at + mark_len;
        // An odd number of ``` before the mark puts it inside a code fence.
        if text[..at].matches("```").count() % 2 == 1 {
            continue;
        }
        // Position: a line start (leading whitespace allowed) or a mark
        // glued directly to the punctuation before it. A mark separated by
        // a space is how prose MENTIONS the mark — `the tool_call>{…}` is
        // the model showing the format, never a call.
        let before = &text[..at];
        let trimmed_before = before.trim_end_matches([' ', '\t']);
        let line_start = trimmed_before.is_empty() || trimmed_before.ends_with('\n');
        let glued = !line_start
            && before.len() == trimmed_before.len()
            && trimmed_before
                .chars()
                .next_back()
                .is_some_and(|prev| !prev.is_alphanumeric() && prev != '_' && prev != '<');
        if !line_start && !glued {
            continue;
        }
        let after = &text[at + mark_len..];
        let payload = after.trim_start();
        if !payload.starts_with('{') {
            continue;
        }
        let lead = after.len() - payload.len();
        let Some(json_end) = skip_json_value(payload, 0) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload[..json_end]) else {
            continue;
        };
        let Some((name, args)) = name_and_arguments(&value) else {
            continue;
        };
        let call = resolve_call(name, args, allowed_tools);
        if call.name == INVALID_TOOL_NAME {
            // Not a tool this turn offers: prose showing the format.
            continue;
        }
        // The span runs through the JSON and an optional close tag.
        let json_abs_end = at + mark_len + lead + json_end;
        let mut span_end = json_abs_end;
        let rest = text[json_abs_end..].trim_start();
        for name in TOOL_TAG_NAMES {
            if let Some(after_close) = rest.strip_prefix(&format!("</{name}>")) {
                span_end = text.len() - after_close.len();
                break;
            }
        }
        candidates.push((at, span_end, call));
    }
    // A candidate is a call only when nothing but whitespace separates it
    // from the end of the reply or from the next accepted call: prose that
    // goes on after the mark is discussing the format, not calling.
    let mut accepted: Vec<(usize, usize, ToolCallRequest)> = Vec::new();
    let mut tail = text.len();
    for (at, span_end, call) in candidates.into_iter().rev() {
        if span_end <= tail && text[span_end..tail].trim().is_empty() {
            tail = at;
            accepted.push((at, span_end, call));
        }
    }
    accepted.reverse();
    accepted
}

/// The calls the headless-mark net reads in `text`, in order.
fn parse_headless_calls(text: &str, allowed_tools: &[ToolType]) -> Vec<ToolCallRequest> {
    headless_call_spans(text, allowed_tools)
        .into_iter()
        .map(|(_, _, call)| call)
        .collect()
}

/// Does this unterminated payload still look like the beginning of a tool
/// call? A JSON object/array (possibly cut mid-way) or one of the XML function
/// shapes: those are truncated calls and the fallback keeps them. Anything
/// else is prose that carried a literal open tag, and prose is never a
/// payload — eating the rest of the reply into a malformed call hid the
/// model's text and produced noise (2026-10-21, mimo-v2.6-flash).
fn looks_like_tool_payload(raw: &str) -> bool {
    let head = raw.trim_start();
    head.starts_with('{')
        || head.starts_with('[')
        // The 2026-08-22 shape: an object that lost its opening brace.
        || head.starts_with(r#""name"#)
        || head.starts_with("<function")
        || head.starts_with("<invoke")
}

pub fn parse_tool_calls(text: &str, allowed_tools: &[ToolType]) -> Vec<ToolCallRequest> {
    // DeepSeek's DSML block form is not a `<tool_call>` envelope at all: the
    // call lives in its own `invoke` / `parameter` children. Scanned on its
    // own, before anything looks for a `<tool_call>`: a reply that carries the
    // block form never carries the JSON one, and the scanner below cannot see
    // it (2026-11-15: the turn ended as if nothing had been asked).
    let dsml = parse_dsml_calls(text, allowed_tools);
    if !dsml.is_empty() {
        return dsml;
    }
    // Qwen's text protocol wrote a call with no `<tool_call>` wrapper:
    // `<function=read_file("path": "…", "limit": 400)`. Nothing in the block
    // scanner starts on `<function=`, so without this the call did not exist
    // and the model, told its format was wrong, spent its turn apologising.
    if find_next_tool_open(text).is_none() {
        let bare = parse_bare_function_calls(text, allowed_tools);
        if !bare.is_empty() {
            return bare;
        }
        // Safety net for a mark that lost its `<` (Mistral, 17-12-2026): with
        // no well-formed tag anywhere in the reply, a `tool_call>{…}` at a
        // line start or glued to the end of the prose is read as a call.
        let headless = parse_headless_calls(text, allowed_tools);
        if !headless.is_empty() {
            return headless;
        }
    }
    let mut calls = Vec::new();
    let mut declined: Option<&str> = None;
    let mut remaining = text;
    let mut in_fence = false;
    while let Some((start, open_len)) = find_next_tool_open(remaining) {
        if remaining[..start].matches("```").count() % 2 == 1 {
            in_fence = !in_fence;
        }
        if in_fence {
            // Literal example inside a fenced code block: not a real call.
            // Skip past this open tag and keep scanning for a real one.
            remaining = &remaining[start + open_len..];
            continue;
        }

        // A model that writes `<tool_call> <tool_call>{…}` has opened twice.
        // Without this the second tag becomes the payload, the JSON never
        // parses, and the call disappears with no error for anyone to see.
        let after_open = skip_repeated_opens(&remaining[start + open_len..]);
        if let Some((end, close_len)) = find_next_tool_close(after_open) {
            let json_str = after_open[..end].trim();
            let parsed = parse_tool_call_json(json_str, "closed");
            match parsed.as_ref().and_then(name_and_arguments) {
                Some((name, args)) => {
                    tracing::debug!(name = %name, "tool_call parsed ok");
                    calls.push(resolve_call(name, args, allowed_tools));
                }
                None => match parse_xml_tool_call(json_str) {
                    Some((name, args)) => {
                        tracing::warn!(
                            name = %name,
                            "tool_call arrived in an XML shape; parsed it instead of failing"
                        );
                        calls.push(resolve_call(name, args, allowed_tools));
                    }
                    None if !looks_like_tool_payload(json_str)
                        && find_next_tool_open(json_str).is_some() =>
                    {
                        // Prose that carried tag literals and closed on a call
                        // behind it: that close belongs to the later call, so
                        // skip the open and keep scanning instead of eating the
                        // call along with the prose. A garbage block of its own
                        // (no call behind it) falls through to the
                        // malformed-call error: silence kills runs.
                        remaining = after_open;
                        continue;
                    }
                    None => calls.push(malformed_call(json_str)),
                },
            }
            remaining = &after_open[end + close_len..];
        } else {
            // Fallback for truncated/cut-off tool calls: parse the rest of the text
            let json_str = after_open.trim();
            let parsed = parse_tool_call_json(json_str, "unterminated");
            match parsed.as_ref().and_then(name_and_arguments) {
                Some((name, args)) => {
                    tracing::debug!(name = %name, "truncated tool_call parsed ok");
                    calls.push(resolve_call(name, args, allowed_tools));
                }
                None => match parse_xml_tool_call(json_str) {
                    Some((name, args)) => {
                        tracing::warn!(
                            name = %name,
                            "tool_call arrived in an XML shape; parsed it instead of failing"
                        );
                        calls.push(resolve_call(name, args, allowed_tools));
                    }
                    None if !looks_like_tool_payload(json_str) => {
                        // An open tag the model never closed whose payload is
                        // not call-shaped is prose carrying a literal tag: the
                        // rest of the text is NOT its payload. Skip the tag,
                        // keep scanning so the real call after it still runs,
                        // and above all do not swallow the reply into a
                        // malformed call (seen 2026-10-21: thinkings cut at
                        // "My prose accidentally included a").
                        declined.get_or_insert(json_str);
                        remaining = after_open;
                        continue;
                    }
                    None => calls.push(malformed_call(json_str)),
                },
            }
            break;
        }
    }
    // The 2026-08-22 contract: a turn is never left with no calls when the
    // model wrote something call-shaped — silence ended runs mid-task. Prose
    // spans are not calls and must not eat text or the call behind them; but
    // if declining them would leave the turn silent, answer with the
    // malformed-call error quoting what arrived.
    if calls.is_empty() {
        if let Some(raw) = declined {
            calls.push(malformed_call(raw));
        }
    }
    calls
}

fn is_allowed_tool_name(name: &str, allowed_tools: &[ToolType]) -> bool {
    allowed_tools.iter().any(|t| t.name() == name)
}

/// The name a model wrote is not always the name we offer. Turn what it asked
/// for into something the turn can act on.
///
/// Dropping an unusable call — which is what happened before, behind a
/// `warn!` — left the turn with no tool calls at all, so it took the
/// natural-stop path and ended. The model asked for something and got silence.
///
/// Borrowed from opencode: repair the name if it is merely mis-cased, and
/// otherwise route it to [`INVALID_TOOL_NAME`], whose result explains the
/// problem. Either way the turn continues, because a tool call exists.
fn resolve_call(
    name: String,
    arguments: serde_json::Value,
    allowed_tools: &[ToolType],
) -> ToolCallRequest {
    if is_allowed_tool_name(&name, allowed_tools) {
        return ToolCallRequest { name, arguments };
    }
    // Case is the common miss: models write `Read` for `read_file`.
    if let Some(matched) = allowed_tools
        .iter()
        .find(|tool| tool.name().eq_ignore_ascii_case(&name))
    {
        tracing::debug!(asked = %name, resolved = %matched.name(), "tool_call name repaired by case");
        return ToolCallRequest {
            name: matched.name().to_string(),
            arguments,
        };
    }
    tracing::warn!(
        name = %name,
        "tool_call name not in the tools offered this turn; answering with an error"
    );
    ToolCallRequest {
        name: INVALID_TOOL_NAME.to_string(),
        arguments: serde_json::json!({
            "tool": name,
            "error": format!(
                "`{name}` is not a tool available in this turn. Use one of the tools listed \
                 in the system prompt, or answer without calling a tool."
            ),
        }),
    }
}

/// Name of the internal tool a rejected call is routed to. It is deliberately
/// never offered to the model — it exists so the runtime has somewhere to put
/// an answer, not so the model can call it.
pub const INVALID_TOOL_NAME: &str = "__invalid_tool_call";

fn parse_tool_call_json(json_str: &str, context: &'static str) -> Option<serde_json::Value> {
    // A model that dropped the opening brace still said exactly what it wanted.
    // Every candidate here already starts with `{`, so the recursion is one
    // level deep and cannot spin.
    for candidate in restore_object_braces(json_str) {
        if let Some(value) = parse_tool_call_json(&candidate, context) {
            tracing::warn!(
                tool_call_context = context,
                raw_head = %log_head_fragment(json_str, 120),
                "tool_call JSON recovered by restoring the object braces"
            );
            return Some(value);
        }
    }
    match serde_json::from_str::<serde_json::Value>(json_str) {
        Ok(value) => return Some(value),
        Err(first_error) => {
            tracing::debug!(
                tool_call_context = context,
                error = %first_error,
                bytes = json_str.len(),
                "tool_call JSON parse failed; trying repair"
            );

            let repaired = repair_json_strings(json_str);
            match serde_json::from_str::<serde_json::Value>(&repaired) {
                Ok(value) => return Some(value),
                Err(repair_error) => {
                    if let Some((prefix, trailing)) = balanced_json_prefix(&repaired) {
                        if let Ok(value) = serde_json::from_str::<serde_json::Value>(prefix) {
                            tracing::warn!(
                                tool_call_context = context,
                                name = value["name"].as_str().unwrap_or("?"),
                                raw_bytes = json_str.len(),
                                prefix_bytes = prefix.len(),
                                trailing_bytes = trailing.len(),
                                trailing_head = %log_head_fragment(trailing, 240),
                                "tool_call JSON recovered from balanced prefix; ignored trailing content"
                            );
                            return Some(value);
                        }
                    }

                    if let Some((value, suffix)) = parse_with_completion_suffix(&repaired) {
                        tracing::warn!(
                            tool_call_context = context,
                            name = value["name"].as_str().unwrap_or("?"),
                            raw_bytes = json_str.len(),
                            appended_suffix = %log_head_fragment(&suffix, 80),
                            "tool_call JSON recovered by appending completion suffix"
                        );
                        return Some(value);
                    }

                    if let Some(value) = recover_fenixpad_text_mcp_call(json_str) {
                        tracing::warn!(
                            tool_call_context = context,
                            raw_bytes = json_str.len(),
                            tool_name = value
                                .get("arguments")
                                .and_then(|v| v.get("tool_name"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("?"),
                            text_chars = value
                                .get("arguments")
                                .and_then(|v| v.get("arguments"))
                                .and_then(|v| v.get("text"))
                                .and_then(|v| v.as_str())
                                .map(|v| v.chars().count())
                                .unwrap_or(0),
                            "tool_call JSON recovered as lenient FenixPad text mcp_call"
                        );
                        return Some(value);
                    }

                    if let Some(value) = recover_unescaped_quote_text_field(json_str) {
                        tracing::warn!(
                            tool_call_context = context,
                            raw_bytes = json_str.len(),
                            name = value["name"].as_str().unwrap_or("?"),
                            recovered_field = value
                                .get("__recovered_field")
                                .and_then(|v| v.as_str())
                                .unwrap_or("?"),
                            "tool_call JSON recovered via unescaped-inner-quote free-text field"
                        );
                        let mut value = value;
                        if let Some(obj) = value.as_object_mut() {
                            obj.remove("__recovered_field");
                        }
                        return Some(value);
                    }

                    log_tool_call_json_failure(
                        context,
                        json_str,
                        &repaired,
                        &first_error,
                        &repair_error,
                    );
                    None
                }
            }
        }
    }
}

/// Candidate repairs for an object body written without its braces.
///
/// Seen on 2026-08-22: `<tool_call>"name": "web_search", "arguments": {…}`.
/// Nothing about that is ambiguous — the braces are the only thing missing —
/// but `serde_json` reads it as a bare string and the call is lost.
///
/// The guard is deliberately narrow: the payload must open on a quoted key
/// followed by a colon. Prose never does that, so this cannot swallow text
/// the model meant as words. Two candidates are offered because the model may
/// or may not have written the closing brace; a stray trailing one is stripped
/// downstream by [`balanced_json_prefix`], and a missing one by
/// [`parse_with_completion_suffix`].
fn restore_object_braces(json_str: &str) -> Vec<String> {
    let trimmed = json_str.trim();
    if trimmed.is_empty() || trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Vec::new();
    }
    let Some(after_quote) = trimmed.strip_prefix('"') else {
        return Vec::new();
    };
    let Some(key_end) = find_next_unescaped_quote(after_quote, 0) else {
        return Vec::new();
    };
    if !after_quote[key_end + 1..].trim_start().starts_with(':') {
        return Vec::new();
    }
    vec![format!("{{{trimmed}}}"), format!("{{{trimmed}")]
}

/// Names a tool block can open with. The wrapper around them varies by model
/// and is tolerated; see [`find_tag`].
const TOOL_TAG_NAMES: [&str; 2] = ["tool_call", "tool_action"];

/// Anything a model may put between `<` and the tag name.
///
/// DeepSeek-V4-Flash emits `<｜DSML｜tool_call>` — its own special-token
/// wrapper ("DeepSeek Makeup Language") around an otherwise correct block.
/// opencode hit the same thing through native tool calling and closed it as
/// not planned, because there they get pure DSML markup with no JSON in it.
/// Through the text protocol we get our own JSON in someone else's envelope,
/// which is one delimiter away from working — so it is tolerated rather than
/// reported.
///
/// Bounded and punctuation-only on purpose: the wrapper may not contain
/// whitespace, `>` or alphanumerics beyond a short marker, so this cannot
/// swallow prose that happens to sit before the word.
const MAX_TAG_WRAPPER_BYTES: usize = 24;

fn find_tag(text: &str, closing: bool) -> Option<(usize, usize)> {
    TOOL_TAG_NAMES
        .into_iter()
        .filter_map(|name| find_tag_named(text, name, closing))
        .min_by_key(|(index, _)| *index)
}

/// Round `index` DOWN to the nearest character boundary in `text`.
///
/// `MAX_TAG_WRAPPER_BYTES` counts bytes, so subtracting it from a length lands
/// wherever it lands — and slicing a `str` at a byte that sits inside a
/// character is a panic, not an error. It took one accented word in the right
/// position to kill a swarm coordinator mid-run:
///
/// > thread 'tokio-rt-worker' panicked at parser.rs:397:35:
/// > start byte index 134 is not a char boundary; it is inside 'í'
///
/// Walking back at most three bytes reaches a boundary for any UTF-8 sequence.
/// (`str::floor_char_boundary` does exactly this but is still unstable.)
pub(crate) fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn find_tag_named(text: &str, name: &str, closing: bool) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(hit) = text[from..].find(name) {
        let at = from + hit;
        let after = &text[at + name.len()..];
        // The block must actually close its tag right after the name.
        if !after.starts_with('>') {
            from = at + name.len();
            continue;
        }
        let before = &text[..at];
        let window_start =
            floor_char_boundary(before, before.len().saturating_sub(MAX_TAG_WRAPPER_BYTES));
        if let Some(open) = before[window_start..].rfind('<') {
            let open = window_start + open;
            let wrapper = &text[open + 1..at];
            let wrapper = match (closing, wrapper.strip_prefix('/')) {
                // A closing tag needs its slash, an opening tag must not have one.
                (true, Some(rest)) => rest,
                (true, None) => {
                    from = at + name.len();
                    continue;
                }
                (false, Some(_)) => {
                    from = at + name.len();
                    continue;
                }
                (false, None) => wrapper,
            };
            if is_tag_wrapper(wrapper) {
                return Some((open, at + name.len() + 1 - open));
            }
        }
        from = at + name.len();
    }
    None
}

/// Whether what sits between `<` and the tag name is a wrapper rather than
/// part of a different word.
///
/// The discriminator is the character that *touches* the name, not the whole
/// wrapper: `DSML` is letters, so banning letters outright would reject the
/// very case this exists for. What separates `▌DSML▌tool_call` from
/// `get_tool_call` is that one ends on a marker and the other ends on an
/// identifier character.
fn is_tag_wrapper(wrapper: &str) -> bool {
    // Empty is the plain `<tool_call>` tag.
    let Some(last) = wrapper.chars().next_back() else {
        return true;
    };
    if last.is_alphanumeric() || last == '_' {
        return false;
    }
    // A tag never spans whitespace or another angle bracket.
    !wrapper.contains(['<', '>', '/']) && !wrapper.chars().any(char::is_whitespace)
}

fn find_next_tool_open(text: &str) -> Option<(usize, usize)> {
    find_tag(text, false)
}

fn find_next_tool_close(text: &str) -> Option<(usize, usize)> {
    find_tag(text, true)
}

/// Cut every span of `text` that [`parse_tool_calls`] would read as tool
/// markup: each opening tag, in whatever wrapper the model wore it, through the
/// end of its close tag — plus the tags left over when a model wrote a close
/// with no block before it, and the headless marks the safety net reads
/// (under the same allowlist, so a mark the parser left as prose stays).
///
/// It exists for the canonical rebuild of a persisted reply. Rebuilding the
/// text from the calls the parser understood and then keeping the model's own
/// markup alongside them would reparse into a SECOND copy of a call the turn
/// already made, and the tool would run twice.
///
/// Fence bookkeeping mirrors `parse_tool_calls` exactly: a tag inside a ````
/// block is the model explaining the format, which the parser never acts on, so
/// it is prose and stays.
pub(crate) fn strip_tool_markup(text: &str, allowed_tools: &[ToolType]) -> String {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    let mut in_fence = false;
    loop {
        let open = find_next_tool_open(&text[from..]);
        let close = find_next_tool_close(&text[from..]);
        let (at, len, opening) = match (open, close) {
            (None, None) => break,
            // Earliest tag wins, so the spans come out in text order and a
            // closing tag never lands inside a block's own span.
            (Some((o_at, _)), Some((c_at, c_len))) if c_at < o_at => (from + c_at, c_len, false),
            (Some((o_at, o_len)), _) => (from + o_at, o_len, true),
            (None, Some((c_at, c_len))) => (from + c_at, c_len, false),
        };
        if opening {
            // Same fence test `parse_tool_calls` applies, on the same slice it
            // applies it to: the text still to be scanned, not the whole reply.
            // Counting from the start of the reply instead would leave the
            // state one toggle off and swallow the real call that follows a
            // fenced example.
            if text[from..at].matches("```").count() % 2 == 1 {
                in_fence = !in_fence;
            }
            if in_fence {
                from = at + len;
                continue;
            }
        } else if in_fence {
            // The close of a fenced example: part of the explanation, not a tag.
            from = at + len;
            continue;
        }
        // A block the model never closed takes the rest of the text with it:
        // past an unterminated tag there is no prose of its own, only the
        // payload the truncated-call branch above would have read.
        let end = if opening {
            let tail = &text[at + len..];
            match find_next_tool_close(tail) {
                Some((rel, close_len)) => {
                    // Judge the payload after the same leading-open skip the
                    // parser applies, or a doubly-opened call (the ornith
                    // shape) would be mistaken for prose and kept as text.
                    let payload = skip_repeated_opens(&tail[..rel]);
                    if looks_like_tool_payload(payload) || find_next_tool_open(payload).is_none() {
                        // A call — parsed or broken. A garbage block of its
                        // own is a broken call: its text lives in the
                        // rendered error, not as prose.
                        at + len + rel + close_len
                    } else {
                        // Prose between tag literals whose close belongs to a
                        // call behind it: cut the open; the close comes back
                        // around as a stray tag and the nested call is its
                        // own span.
                        at + len
                    }
                }
                // Mirror of the parser: an unterminated open over prose is a
                // stray tag, not a truncated call — cut the tag, keep the text.
                None if !looks_like_tool_payload(skip_repeated_opens(tail)) => at + len,
                None => text.len(),
            }
        } else {
            at + len
        };
        spans.push((at, end));
        from = end;
    }
    // A DSML block is markup of the same kind: the parser reads it, so the
    // rebuild must not keep it next to the calls it produced.
    spans.extend(dsml_spans(text));
    // The headless-mark net, under exactly the gate the parser applies: it
    // runs only when no DSML block, no well-formed open tag and no bare
    // `<function=…>` call owns the reply first.
    if parse_dsml_calls(text, allowed_tools).is_empty()
        && find_next_tool_open(text).is_none()
        && parse_bare_function_calls(text, allowed_tools).is_empty()
    {
        spans.extend(
            headless_call_spans(text, allowed_tools)
                .into_iter()
                .map(|(at, end, _)| (at, end)),
        );
    }
    if spans.is_empty() {
        return text.to_string();
    }
    // Both families come out in text order, and a span nested inside another
    // one must not rewind the cursor.
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for (at, end) in spans {
        if at < cursor {
            continue;
        }
        out.push_str(&text[cursor..at]);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    out
}

/// Parse a tool call written in one of the XML shapes models drift to when the
/// JSON block is not what their training produced: the generic function-call
/// syntax (open tag function=NAME with parameter children) and the invoke
/// wrapper style (function_calls / invoke with parameter children). Seen on
/// 2026-10-21 arriving from mimo-v2.6-flash on Windows and Linux inside a
/// tool-call block: the JSON parse failed, the call was answered as
/// malformed, and the model burned turns re-explaining formats instead of
/// working. Returns the tool name and its arguments; None when raw is
/// neither shape.
fn parse_xml_tool_call(raw: &str) -> Option<(String, serde_json::Value)> {
    const GT_CH: char = '>';
    const FN: &str = "<function=";
    const FN_END: &str = "</function>";
    const INVOKE: &str = "<invoke";
    const INVOKE_END: &str = "</invoke>";
    let trimmed = raw.trim();
    // MiMo sometimes glues a JSON opener onto its XML shape and drops the `<`:
    // `{"function=bash>…`. What precedes `function=` there is only noise.
    let xml_fn = trimmed.strip_prefix(FN).or_else(|| {
        let bare = trimmed.trim_start_matches(['{', '"', '<', ' ']);
        // `<function bash>`: the name after a space instead of `=`.
        bare.strip_prefix(&FN[1..])
            .or_else(|| bare.strip_prefix("function "))
    });
    if let Some(rest) = xml_fn {
        let rest = rest.trim_start();
        let name_len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
            .unwrap_or(rest.len());
        let name = rest[..name_len].to_string();
        if name.is_empty() {
            return None;
        }
        // `<function=bash", "arguments": {…}}`: JSON arguments after the name.
        let after_name = &rest[name_len..];
        let after_name = after_name
            .strip_prefix('"')
            .unwrap_or(after_name)
            .trim_start_matches([' ', ',']);
        if let Some(json) = after_name.strip_prefix("\"arguments\"") {
            let json = json.trim_start().strip_prefix(':')?.trim_start();
            let args = serde_json::Deserializer::from_str(json)
                .into_iter::<serde_json::Value>()
                .next()?
                .ok()?;
            return args.is_object().then_some((name, args));
        }
        // `<function=read_file("path": "…", "limit": 400)`: a JSON object
        // body with the braces left off. The name is already read; what
        // follows is the argument list in parentheses.
        if let Some(body) = after_name.trim_start().strip_prefix('(') {
            let body = body.trim_end();
            let body = body.strip_suffix(')').unwrap_or(body);
            let wrapped = format!("{{{body}}}");
            if let Ok(serde_json::Value::Object(args)) = serde_json::from_str(&wrapped) {
                return Some((name, serde_json::Value::Object(args)));
            }
        }
        let name_end = name_len + rest[name_len..].find(GT_CH)?;
        let body_start = name_end + 1;
        let body_end = rest[body_start..]
            .find(FN_END)
            .map(|i| body_start + i)
            .unwrap_or(rest.len());
        let mut args = serde_json::Map::new();
        insert_xml_params(&rest[body_start..body_end], &mut args);
        return Some((name, serde_json::Value::Object(args)));
    }
    let invoke_at = trimmed.find(INVOKE)?;
    let after = &trimmed[invoke_at + INVOKE.len()..];
    let open_end = after.find(GT_CH)?;
    let name = xml_attr(&after[..open_end], "name")?;
    let body_start = open_end + 1;
    let body_end = after[body_start..]
        .find(INVOKE_END)
        .map(|i| body_start + i)
        .unwrap_or(after.len());
    let mut args = serde_json::Map::new();
    insert_xml_params(&after[body_start..body_end], &mut args);
    Some((name, serde_json::Value::Object(args)))
}

/// The mark every DSML tag carries, in the two bar spellings that reach the
/// text: the template's own fullwidth bar (U+FF5C, written here only as an
/// escape — it is a control token of the model) and a plain-bar twin, which a
/// proxy or a client may have normalised it to.
const DSML_MARKS: [&str; 2] = ["\u{FF5C}DSML\u{FF5C}", "|DSML|"];

/// One DSML tag located in the reply.
struct DsmlTag<'a> {
    closing: bool,
    name: &'a str,
    /// What sits between the tag's name and its `>`.
    attrs: &'a str,
    /// Byte just past the tag's `>`, or the end of the text when the stream
    /// cut the tag in half.
    end: usize,
}

impl DsmlTag<'_> {
    /// Whether the tag says `key="true"`. On a `parameter` that means its value
    /// is literal text — a shell command, a file's content — and not a JSON
    /// scalar, which is how DeepSeek marks its string arguments.
    fn says_true(&self, key: &str) -> bool {
        self.attrs.contains(&format!("{key}=\"true\""))
            || self.attrs.contains(&format!("{key}='true'"))
    }
}

/// Read the DSML tag that begins at `at`.
///
/// `at` points at the tag's `<` when the mark kept it, and at the bar itself
/// when the stream ate the angle bracket — both arrivals are shapes of their
/// own. The slash of a closing tag may sit on either side of the mark:
/// DeepSeek really writes `</|DSML| invoke>`, and `<|/DSML|invoke>` is the same
/// tag written around the mark.
fn dsml_tag_at(text: &str, at: usize) -> Option<DsmlTag<'_>> {
    let mut rest = &text[at..];
    let mut closing = false;
    if let Some(after) = rest.strip_prefix('<') {
        rest = after;
    }
    if let Some(after) = rest.strip_prefix('/') {
        closing = true;
        rest = after;
    }
    rest = strip_dsml_bar(rest)?;
    if let Some(after) = rest.strip_prefix('/') {
        closing = true;
        rest = after;
    }
    rest = rest.strip_prefix("DSML")?;
    rest = strip_dsml_bar(rest)?;
    // The space between the mark and the tag name is the model's, not ours:
    // the real block writes `<|DSML| calls>`, a normalised one may not.
    rest = rest.strip_prefix(' ').unwrap_or(rest);
    let name_len = rest
        .find(|c: char| !c.is_ascii_lowercase())
        .unwrap_or(rest.len());
    let name = &rest[..name_len];
    if !matches!(name, "calls" | "invoke" | "parameter") {
        return None;
    }
    rest = &rest[name_len..];
    let (attrs, end) = match rest.find('>') {
        Some(gt) => (&rest[..gt], text.len() - rest.len() + gt + 1),
        // Cut before its `>`: still a tag, and what is left is its attributes.
        None => (rest, text.len()),
    };
    Some(DsmlTag {
        closing,
        name,
        attrs,
        end,
    })
}

/// Consume one bar of a DSML mark: the template's fullwidth one or its
/// plain-bar twin.
fn strip_dsml_bar(rest: &str) -> Option<&str> {
    rest.strip_prefix('\u{FF5C}')
        .or_else(|| rest.strip_prefix('|'))
}

/// Where the next DSML tag may begin: the `<` (or `</`) in front of the mark
/// when it survived, the mark itself when the stream ate it.
fn next_dsml_tag(text: &str, from: usize) -> Option<usize> {
    let mark = find_any(text.get(from..)?, &DSML_MARKS)? + from;
    let head = &text[..mark];
    let open = if head.ends_with("</") {
        mark - 2
    } else if head.ends_with('<') || head.ends_with('/') {
        // The `<` eaten, or only the `<` of a close tag.
        mark - 1
    } else {
        mark
    };
    // Never behind the caller: a scan that resumes on the mark itself would
    // otherwise hand back the same tag forever.
    Some(open.max(from))
}

/// Whether the text before `at` has opened a ``` fence and not closed it. A
/// DSML block inside one is the model explaining its own format, never a call:
/// the same rule the `<tool_call>` scanner applies.
fn in_fenced_block(text: &str, at: usize) -> bool {
    text[..at].matches("```").count() % 2 == 1
}

/// Byte offset and length of the `</…DSML… name>` that closes the block opened
/// before `from`, if the stream let it through. `None` means the block was cut
/// short: what arrived of it is all there is.
fn find_dsml_close(text: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let mut at = from;
    while let Some(open) = next_dsml_tag(text, at) {
        let Some(tag) = dsml_tag_at(text, open) else {
            at = open + 1;
            continue;
        };
        if tag.name == name {
            // A second opening of the same tag: the first was never closed.
            return tag.closing.then(|| (open, tag.end - open));
        }
        at = tag.end.max(open + 1);
    }
    None
}

/// Read an invoke's `parameter` children into `params`, out of `text[base..end]`.
///
/// Returns false when a parameter lost its name: the call then says it wants a
/// tool without saying with what, and answering it as malformed is better than
/// running it with half of what the model asked for.
fn read_dsml_params(
    text: &str,
    base: usize,
    end: usize,
    params: &mut serde_json::Map<String, serde_json::Value>,
) -> bool {
    let bounded = &text[..end];
    let mut at = base;
    while at < end {
        let Some(open) = next_dsml_tag(bounded, at) else {
            return true;
        };
        let Some(tag) = dsml_tag_at(bounded, open) else {
            at = open + 1;
            continue;
        };
        if tag.closing || tag.name != "parameter" {
            at = tag.end.max(open + 1);
            continue;
        }
        let Some(key) = xml_attr(tag.attrs, "name").filter(|key| !key.trim().is_empty()) else {
            return false;
        };
        let value_start = tag.end;
        let (value_end, after) = match find_dsml_close(bounded, value_start, "parameter") {
            Some((rel, len)) => (rel, rel + len),
            // A value the stream cut: what arrived is the value.
            None => (end, end),
        };
        let raw = text[value_start..value_end].trim();
        let value = if tag.says_true("string") {
            serde_json::Value::String(raw.to_string())
        } else {
            serde_json::from_str(raw).unwrap_or_else(|_| serde_json::Value::String(raw.to_string()))
        };
        params.insert(key, value);
        at = after.max(open + 1);
    }
    true
}

/// DeepSeek does not always answer with a `<|DSML|tool_call>{json}` envelope:
/// it writes the block form of its DSML marks — a `calls` wrapper, one
/// `invoke name="…"` per call and a `parameter name="…"` per argument — and
/// the parser knew only the JSON one, so the turn "ended" with nothing run.
/// Seen raw on 2026-11-15 in a `deepseek-v4.1-flash` sub-agent reply; the run
/// finished on its first turn.
///
/// A parameter marked `string="true"` carries literal text (code, commands)
/// and is taken as written; one without the mark is a single JSON scalar, the
/// same rule the XML shapes follow.
///
/// What cannot be read is answered, never dropped: silence ends runs. A block
/// that says it wants a tool but cannot be parsed is routed to
/// [`INVALID_TOOL_NAME`], whose result asks the model for the good format.
fn parse_dsml_calls(text: &str, allowed_tools: &[ToolType]) -> Vec<ToolCallRequest> {
    let mut calls = Vec::new();
    let mut wrapper: Option<usize> = None;
    let mut at = 0usize;
    while let Some(open) = next_dsml_tag(text, at) {
        if in_fenced_block(text, open) {
            at = open + 1;
            continue;
        }
        let Some(tag) = dsml_tag_at(text, open) else {
            at = open + 1;
            continue;
        };
        if tag.closing {
            at = tag.end.max(open + 1);
            continue;
        }
        if tag.name == "calls" {
            wrapper.get_or_insert(open);
            at = tag.end.max(open + 1);
            continue;
        }
        // A stray `parameter` belongs to no invoke: markup, not a call.
        if tag.name != "invoke" {
            at = tag.end.max(open + 1);
            continue;
        }
        let Some(name) = xml_attr(tag.attrs, "name").filter(|name| !name.trim().is_empty()) else {
            calls.push(dsml_malformed_call(&text[open..]));
            at = tag.end.max(open + 1);
            continue;
        };
        let close = find_dsml_close(text, tag.end, "invoke");
        let body_end = close.map(|(rel, _)| rel).unwrap_or(text.len());
        let next = close.map(|(rel, len)| rel + len).unwrap_or(text.len());
        let mut params = serde_json::Map::new();
        if read_dsml_params(text, tag.end, body_end, &mut params) {
            calls.push(resolve_call(
                name.trim().to_string(),
                serde_json::Value::Object(params),
                allowed_tools,
            ));
        } else {
            calls.push(dsml_malformed_call(&text[open..body_end]));
        }
        at = next.max(open + 1);
    }
    if calls.is_empty() {
        if let Some(open) = wrapper {
            // A `calls` wrapper holding no readable invoke — an empty block, or
            // one the stream cut to its own tail — is still a call the model
            // tried to make.
            calls.push(dsml_malformed_call(&text[open..]));
        }
    }
    calls
}

/// A DSML block that held no readable call. Its result carries the fragment
/// and the format to write instead: dropping it would end the turn as if
/// nothing had been asked.
fn dsml_malformed_call(raw: &str) -> ToolCallRequest {
    tracing::warn!(
        raw_head = %log_head_fragment(raw, 240),
        "DSML block held no readable tool call; answering with an error"
    );
    ToolCallRequest {
        name: INVALID_TOOL_NAME.to_string(),
        arguments: serde_json::json!({
            "tool": "(malformed DSML tool call)",
            "wrote": log_head_fragment(raw, 240),
            "error": format!(
                "That tool call arrived in DSML markup and could not be read. Write it again as \
                 one complete JSON object inside a single <tool_call> block: \
                 {{\"name\": \"…\", \"arguments\": {{…}}}}. What arrived was: {}",
                log_head_fragment(raw, 240)
            ),
        }),
    }
}

/// Every DSML span of `text`, outermost tag first, for [`strip_tool_markup`]:
/// the model's own markup must not be persisted next to the calls the parser
/// read, or the next request re-reads it into a second copy of the call.
fn dsml_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = 0usize;
    while let Some(open) = next_dsml_tag(text, at) {
        if in_fenced_block(text, open) {
            at = open + 1;
            continue;
        }
        let Some(tag) = dsml_tag_at(text, open) else {
            at = open + 1;
            continue;
        };
        if tag.closing {
            at = tag.end.max(open + 1);
            continue;
        }
        // A wrapper takes its children with it; an invoke, its parameters.
        let end = match find_dsml_close(text, tag.end, tag.name) {
            Some((rel, len)) => rel + len,
            // Unterminated: past the tag there is only its payload.
            None => text.len(),
        };
        spans.push((open, end));
        at = end.max(open + 1);
    }
    spans
}

/// The earliest of several literal markers, so the two bar spellings of a DSML
/// mark match in one scan.
fn find_any(text: &str, needles: &[&str]) -> Option<usize> {
    needles.iter().filter_map(|needle| text.find(needle)).min()
}
/// Read a key=value attribute out of an XML open tag.
fn xml_attr(attrs: &str, key: &str) -> Option<String> {
    let pat = format!("{key}=\"");
    let at = attrs.find(&pat)?;
    let rest = &attrs[at + pat.len()..];
    let end = rest.find(DQ_CH)?;
    Some(rest[..end].to_string())
}

/// Collect parameter children into args, whichever spelling arrived:
/// parameter=VALUE open tags or parameter name=VALUE open tags. Values parse
/// as JSON scalars when they are one and stay strings otherwise, so numeric
/// fields (offset, limit) still reach the tools typed as numbers.
fn insert_xml_params(body: &str, args: &mut serde_json::Map<String, serde_json::Value>) {
    const GT_CH: char = '>';
    const PARAM: &str = "<parameter";
    const PARAM_END: &str = "</parameter>";
    let mut rest = body;
    while let Some(start) = rest.find(PARAM) {
        let after = &rest[start + PARAM.len()..];
        let Some(open_end) = after.find(GT_CH) else {
            break;
        };
        let attrs = &after[..open_end];
        let key = match attrs.strip_prefix('=') {
            Some(bare) => Some(bare.trim().trim_matches(DQ_CH).to_string()),
            None => xml_attr(attrs, "name"),
        };
        let body_start = open_end + 1;
        let body_end = after[body_start..]
            .find(PARAM_END)
            .map(|i| body_start + i)
            .unwrap_or(after.len());
        let value = after[body_start..body_end].trim().to_string();
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            let parsed = serde_json::from_str::<serde_json::Value>(&value)
                .unwrap_or_else(|_| serde_json::Value::String(value));
            args.insert(key, parsed);
        }
        rest = &after[body_end..];
    }
}

const DQ_CH: char = '"';

/// Takes back the arguments a model wrote as XML inside a JSON string, as in
/// `{"type": "html\n<parameter name=\"title\">Prueba", "content": "…"}`: the
/// call says what it wants, only in the wrong syntax.
///
/// Only a short word in front of the tag counts. Real text may well mention
/// `<parameter`, in a file being written or a page about this very format, and
/// that must arrive untouched. An argument the call also set properly wins.
pub fn recover_params_glued_into_strings(arguments: &mut serde_json::Value) {
    const LONGEST_WORD: usize = 40;
    let Some(object) = arguments.as_object_mut() else {
        return;
    };
    let glued: Vec<(String, String, String)> = object
        .iter()
        .filter_map(|(key, value)| {
            let text = value.as_str()?;
            let tag = text.find("<parameter")?;
            let word = text[..tag].trim();
            let is_a_word = !word.is_empty()
                && word.len() <= LONGEST_WORD
                && !word.contains(char::is_whitespace);
            is_a_word.then(|| (key.clone(), word.to_string(), text[tag..].to_string()))
        })
        .collect();
    for (key, word, rest) in glued {
        let mut recovered = serde_json::Map::new();
        insert_xml_params(&rest, &mut recovered);
        if recovered.is_empty() {
            continue;
        }
        object.insert(key, serde_json::Value::String(word));
        for (name, value) in recovered {
            object.entry(name).or_insert(value);
        }
    }
}

fn balanced_json_prefix(s: &str) -> Option<(&str, &str)> {
    let mut start = None;
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in s.char_indices() {
        if start.is_none() {
            if ch.is_whitespace() {
                continue;
            }
            match ch {
                '{' => {
                    start = Some(idx);
                    stack.push('}');
                    continue;
                }
                '[' => {
                    start = Some(idx);
                    stack.push(']');
                    continue;
                }
                _ => return None,
            }
        }

        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }

        match ch {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.pop() != Some(ch) {
                    return None;
                }
                if stack.is_empty() {
                    let end = idx + ch.len_utf8();
                    let trailing = &s[end..];
                    if trailing.trim().is_empty() {
                        return None;
                    }
                    let start = start.unwrap_or(0);
                    return Some((&s[start..end], trailing));
                }
            }
            _ => {}
        }
    }

    None
}

fn parse_with_completion_suffix(repaired: &str) -> Option<(serde_json::Value, String)> {
    let mut suffixes = Vec::new();
    if let Some(suffix) = json_completion_suffix(repaired) {
        suffixes.push(suffix);
    }
    for suffix in ["}", "\"}", "\"]}", "\"]}}", "\"}}"] {
        if !suffixes.iter().any(|existing| existing == suffix) {
            suffixes.push(suffix.to_string());
        }
    }

    for suffix in suffixes {
        let candidate = format!("{repaired}{suffix}");
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&candidate) {
            return Some((value, suffix));
        }
    }

    None
}

fn recover_fenixpad_text_mcp_call(raw: &str) -> Option<serde_json::Value> {
    let name = extract_simple_string_field(raw, "name")?;
    if name != "mcp_call" {
        return None;
    }

    let server_name = extract_simple_string_field(raw, "server_name")
        .or_else(|| extract_simple_string_field(raw, "serverName"))?;
    if server_name != "fenixpad" {
        return None;
    }

    let tool_name = extract_simple_string_field(raw, "tool_name")
        .or_else(|| extract_simple_string_field(raw, "toolName"))?;
    if !matches!(
        tool_name.as_str(),
        "insert_at_cursor" | "replace_selection" | "replace_document"
    ) {
        return None;
    }

    let raw_text = extract_trailing_string_field(raw, "text")?;
    let text = decode_lenient_json_string(raw_text);

    Some(serde_json::json!({
        "name": "mcp_call",
        "arguments": {
            "server_name": server_name,
            "tool_name": tool_name,
            "arguments": {
                "text": text,
            }
        }
    }))
}

/// General fallback for tool calls whose `arguments` contain ONE dominant
/// free-text string field with unescaped inner double-quotes (e.g. a system
/// prompt: `No digas "tú puedes"`). Local models frequently fail to escape
/// those quotes, which desyncs the `in_string` toggle in `repair_json_strings`
/// so the whole call fails to parse and the field is silently dropped.
///
/// This is a conservative last-resort: it only runs after normal parsing and
/// `repair_json_strings` have already failed, so well-formed calls are never
/// touched. It works by locating the offending string value, extracting its
/// raw content between the opening `"` and the structural terminator (the last
/// unescaped `"` followed only by `}`/`]`/`,`/whitespace before the next key or
/// object close), then rebuilding the object with the rest of the fields parsed
/// normally and the recovered value decoded leniently (inner quotes kept).
fn recover_unescaped_quote_text_field(raw: &str) -> Option<serde_json::Value> {
    let name = extract_simple_string_field(raw, "name")?;
    if name.is_empty() {
        return None;
    }

    // Locate the `arguments` object.
    let args_key = "\"arguments\"";
    let key_pos = raw.find(args_key)?;
    let colon_rel = raw[key_pos + args_key.len()..].find(':')?;
    let mut obj_start = key_pos + args_key.len() + colon_rel + 1;
    while let Some(ch) = raw[obj_start..].chars().next() {
        if ch.is_whitespace() {
            obj_start += ch.len_utf8();
        } else {
            break;
        }
    }
    if !raw[obj_start..].starts_with('{') {
        return None;
    }

    let args_slice = &raw[obj_start..];
    let args = recover_object_with_unescaped_quote_field(args_slice)?;

    let recovered_field = args
        .as_object()
        .and_then(|obj| obj.keys().next().cloned())
        .unwrap_or_default();

    Some(serde_json::json!({
        "name": name,
        "arguments": args,
        // internal marker consumed and stripped by the caller for logging
        "__recovered_field": recovered_field,
    }))
}

/// Recovers a JSON object slice (starting at `{`) where exactly one string
/// field value contains unescaped inner double-quotes. Returns the object with
/// that field decoded leniently and all other fields parsed normally.
fn recover_object_with_unescaped_quote_field(obj_slice: &str) -> Option<serde_json::Value> {
    // Find the candidate free-text field: the one whose value, when scanned as a
    // normal JSON string, is terminated by an unescaped `"` that is NOT followed
    // by a structural token (`,` / `}` / `]`). That is the desync point.
    let (field_key, value_start) = find_unescaped_quote_field(obj_slice)?;

    // The real end of the value: the last unescaped `"` whose trailing content
    // (up to the enclosing object's close) is only structural characters.
    let value_end = find_field_value_end(obj_slice, value_start)?;

    let raw_value = &obj_slice[value_start..value_end];
    let decoded = decode_lenient_json_string(raw_value);

    // Build a clean version of the object: replace the messy value with a safe
    // placeholder so the surrounding structure parses, then splice the decoded
    // value back in.
    let placeholder = "BLAZER_RECOVERED_VALUE_PLACEHOLDER";
    // Everything up to and including the opening quote of the value.
    let head = &obj_slice[..value_start];
    let tail = &obj_slice[value_end..];
    let candidate = format!("{head}{placeholder}{tail}");

    // The placeholder sits inside the string, so the head's opening quote plus
    // the tail's closing quote make a valid (empty-ish) string. The tail may
    // carry extra trailing braces from the enclosing object, so parse the
    // balanced object prefix rather than the whole candidate.
    let repaired = repair_json_strings(&candidate);
    let parsed: serde_json::Value = serde_json::from_str(&repaired).ok().or_else(|| {
        balanced_json_prefix(&repaired).and_then(|(prefix, _)| serde_json::from_str(prefix).ok())
    })?;
    let mut obj = parsed.as_object()?.clone();

    // Replace the placeholder value with the real decoded content.
    if let Some(slot) = obj.get_mut(&field_key) {
        if slot.as_str() == Some(placeholder) {
            *slot = serde_json::Value::String(decoded);
        } else {
            return None;
        }
    } else {
        return None;
    }

    Some(serde_json::Value::Object(obj))
}

/// Scans an object slice and returns the (key, value_start_byte) of the first
/// string field whose value terminates at an unescaped `"` that is NOT followed
/// by a valid structural token — i.e. the field whose inner quotes desynced the
/// parser. Returns `None` if the object appears well-formed.
fn find_unescaped_quote_field(obj_slice: &str) -> Option<(String, usize)> {
    let bytes = obj_slice.as_bytes();
    let mut i = 0;
    // Enter the object.
    while i < bytes.len() && bytes[i] != b'{' {
        i += 1;
    }
    i += 1;

    loop {
        // Skip whitespace / commas.
        while i < obj_slice.len() {
            let ch = obj_slice[i..].chars().next()?;
            if ch.is_whitespace() || ch == ',' {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= obj_slice.len() {
            return None;
        }
        // Expect a key opening quote or object close.
        if obj_slice[i..].starts_with('}') {
            return None;
        }
        if !obj_slice[i..].starts_with('"') {
            return None;
        }
        // Read the key.
        let key_start = i + 1;
        let key_end = find_next_unescaped_quote(obj_slice, key_start)?;
        let key = decode_lenient_json_string(&obj_slice[key_start..key_end]);
        i = key_end + 1;
        // Skip to colon.
        while i < obj_slice.len() {
            let ch = obj_slice[i..].chars().next()?;
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if !obj_slice[i..].starts_with(':') {
            return None;
        }
        i += 1;
        while i < obj_slice.len() {
            let ch = obj_slice[i..].chars().next()?;
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= obj_slice.len() {
            return None;
        }

        if obj_slice[i..].starts_with('"') {
            // String value: scan to its (naive) closing unescaped quote.
            let value_start = i + 1;
            let value_end = find_next_unescaped_quote(obj_slice, value_start)?;
            // What follows the closing quote?
            let after = obj_slice[value_end + 1..].trim_start();
            let structurally_ok = after.starts_with(',')
                || after.starts_with('}')
                || after.starts_with(']')
                || after.is_empty();
            if !structurally_ok {
                // Desync point found: this value has unescaped inner quotes.
                return Some((key, value_start));
            }
            // Well-formed string field; advance past it.
            i = value_end + 1;
        } else {
            // Non-string value (object/array/number/bool/null): skip it using a
            // balanced scan. If it's malformed we bail (not our case).
            let end = skip_json_value(obj_slice, i)?;
            i = end;
        }
    }
}

/// Given a value-string start (byte after the opening `"`), returns the byte
/// index of the real closing quote: the last unescaped `"` whose trailing
/// content up to the object close is only structural characters.
fn find_field_value_end(obj_slice: &str, value_start: usize) -> Option<usize> {
    find_trailing_string_quote(obj_slice, value_start)
}

/// Skips a non-string JSON value (object, array, number, bool, null) starting at
/// `start`, returning the byte index just past it. Strings inside nested
/// objects/arrays are handled with normal escape rules.
fn skip_json_value(s: &str, start: usize) -> Option<usize> {
    let first = s[start..].chars().next()?;
    match first {
        '{' | '[' => {
            let mut stack = Vec::new();
            let mut in_string = false;
            let mut escaped = false;
            for (rel, ch) in s[start..].char_indices() {
                let idx = start + rel;
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' && in_string {
                    escaped = true;
                    continue;
                }
                if ch == '"' {
                    in_string = !in_string;
                    continue;
                }
                if in_string {
                    continue;
                }
                match ch {
                    '{' => stack.push('}'),
                    '[' => stack.push(']'),
                    '}' | ']' => {
                        if stack.pop() != Some(ch) {
                            return None;
                        }
                        if stack.is_empty() {
                            return Some(idx + ch.len_utf8());
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        _ => {
            // Scalar: read until a structural delimiter.
            for (rel, ch) in s[start..].char_indices() {
                if matches!(ch, ',' | '}' | ']') {
                    return Some(start + rel);
                }
            }
            Some(s.len())
        }
    }
}

fn extract_simple_string_field(raw: &str, key: &str) -> Option<String> {
    let (start, _) = string_field_bounds(raw, key, false)?;
    let end = find_next_unescaped_quote(raw, start)?;
    Some(decode_lenient_json_string(&raw[start..end]))
}

fn extract_trailing_string_field<'a>(raw: &'a str, key: &str) -> Option<&'a str> {
    let (start, _) = string_field_bounds(raw, key, true)?;
    let end = find_trailing_string_quote(raw, start)?;
    Some(&raw[start..end])
}

fn string_field_bounds(raw: &str, key: &str, last: bool) -> Option<(usize, usize)> {
    let quoted_key = format!("\"{key}\"");
    let key_pos = if last {
        raw.rfind(&quoted_key)?
    } else {
        raw.find(&quoted_key)?
    };
    let after_key = key_pos + quoted_key.len();
    let colon_rel = raw[after_key..].find(':')?;
    let mut value_start = after_key + colon_rel + 1;
    while let Some(ch) = raw[value_start..].chars().next() {
        if !ch.is_whitespace() {
            break;
        }
        value_start += ch.len_utf8();
    }
    if !raw[value_start..].starts_with('"') {
        return None;
    }
    Some((value_start + 1, key_pos))
}

fn find_next_unescaped_quote(raw: &str, start: usize) -> Option<usize> {
    for (rel_idx, ch) in raw[start..].char_indices() {
        let idx = start + rel_idx;
        if ch == '"' && !is_escaped_at(raw, idx) {
            return Some(idx);
        }
    }
    None
}

fn find_trailing_string_quote(raw: &str, start: usize) -> Option<usize> {
    for (rel_idx, ch) in raw[start..].char_indices().rev() {
        let idx = start + rel_idx;
        if ch != '"' || is_escaped_at(raw, idx) {
            continue;
        }
        let trailing = raw[idx + ch.len_utf8()..].trim();
        if !trailing.is_empty()
            && trailing
                .chars()
                .all(|ch| matches!(ch, '}' | ']' | ',' | ' ' | '\n' | '\r' | '\t'))
        {
            return Some(idx);
        }
    }
    None
}

fn is_escaped_at(raw: &str, byte_idx: usize) -> bool {
    let mut slash_count = 0;
    for ch in raw[..byte_idx].chars().rev() {
        if ch == '\\' {
            slash_count += 1;
        } else {
            break;
        }
    }
    slash_count % 2 == 1
}

fn decode_lenient_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }

        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('b') => out.push('\u{0008}'),
            Some('f') => out.push('\u{000c}'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let mut hex = String::new();
                for _ in 0..4 {
                    if let Some(h) = chars.next() {
                        hex.push(h);
                    }
                }
                if let Ok(code) = u32::from_str_radix(&hex, 16) {
                    if let Some(decoded) = char::from_u32(code) {
                        out.push(decoded);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }

    out
}

fn json_completion_suffix(s: &str) -> Option<String> {
    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            continue;
        }
        if in_string {
            continue;
        }

        match ch {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                if stack.last().copied() == Some(ch) {
                    stack.pop();
                }
            }
            _ => {}
        }
    }

    let mut suffix = String::new();
    if in_string {
        suffix.push('"');
    }
    while let Some(ch) = stack.pop() {
        suffix.push(ch);
    }

    (!suffix.is_empty()).then_some(suffix)
}

fn log_tool_call_json_failure(
    context: &'static str,
    raw: &str,
    repaired: &str,
    first_error: &serde_json::Error,
    repair_error: &serde_json::Error,
) {
    let raw_shape = JsonShape::from(raw);
    let repaired_shape = JsonShape::from(repaired);

    tracing::warn!(
        tool_call_context = context,
        first_error = %first_error,
        repair_error = %repair_error,
        raw_bytes = raw.len(),
        raw_chars = raw.chars().count(),
        raw_curly_open = raw_shape.curly_open,
        raw_curly_close = raw_shape.curly_close,
        raw_square_open = raw_shape.square_open,
        raw_square_close = raw_shape.square_close,
        raw_quote_count = raw_shape.quote_count,
        raw_ends_in_string = raw_shape.ends_in_string,
        repaired_bytes = repaired.len(),
        repaired_curly_open = repaired_shape.curly_open,
        repaired_curly_close = repaired_shape.curly_close,
        repaired_square_open = repaired_shape.square_open,
        repaired_square_close = repaired_shape.square_close,
        raw_head = %log_head_fragment(raw, 700),
        raw_tail = %log_tail_fragment(raw, 360),
        repaired_head = %log_head_fragment(repaired, 700),
        "tool_call JSON parse failed after repair"
    );

    if std::env::var_os("BLAZER_TOOL_CALL_PARSE_LOG_FULL").is_some() {
        tracing::warn!(
            tool_call_context = context,
            raw = %raw,
            repaired = %repaired,
            "tool_call JSON parse failed after repair (full candidate dump)"
        );
    }
}

#[derive(Default)]
struct JsonShape {
    curly_open: usize,
    curly_close: usize,
    square_open: usize,
    square_close: usize,
    quote_count: usize,
    ends_in_string: bool,
}

impl JsonShape {
    fn from(s: &str) -> Self {
        let mut shape = JsonShape::default();
        let mut escaped = false;

        for ch in s.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && shape.ends_in_string {
                escaped = true;
                continue;
            }
            if ch == '"' {
                shape.quote_count += 1;
                shape.ends_in_string = !shape.ends_in_string;
                continue;
            }
            if shape.ends_in_string {
                continue;
            }
            match ch {
                '{' => shape.curly_open += 1,
                '}' => shape.curly_close += 1,
                '[' => shape.square_open += 1,
                ']' => shape.square_close += 1,
                _ => {}
            }
        }

        shape
    }
}

fn log_head_fragment(value: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut truncated = false;
    for (idx, ch) in value.chars().enumerate() {
        if idx >= max_chars {
            truncated = true;
            break;
        }
        out.extend(ch.escape_default());
    }
    if truncated {
        out.push_str("...");
    }
    out
}

fn log_tail_fragment(value: &str, max_chars: usize) -> String {
    let chars = value.chars().collect::<Vec<_>>();
    let start = chars.len().saturating_sub(max_chars);
    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    for ch in &chars[start..] {
        out.extend(ch.escape_default());
    }
    out
}

/// Escapes literal control characters (newline, carriage return, tab) inside JSON string
/// values. LLMs frequently emit these unescaped, producing invalid JSON.
fn repair_json_strings(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 64);
    let mut in_string = false;
    let mut escaped = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            escaped = false;
            // `C:\Users\…` writes a backslash JSON does not accept (`\U`).
            // Doubling it keeps the path as written instead of failing the
            // whole call. `\u` only opens an escape when four hex digits follow
            // (2026-10-22: `C:\users\user` failed the whole call on `\u`).
            let unicode_escape = ch == 'u' && {
                let digits: Vec<char> = chars.clone().take(4).collect();
                digits.len() == 4 && digits.iter().all(|d| d.is_ascii_hexdigit())
            };
            // `\b` and `\f` are valid JSON but nobody means a backspace or a
            // form feed inside a tool argument; once the strict parse already
            // failed on a path, `C:\Users\bin\file` means backslashes.
            if matches!(ch, '"' | '\\' | '/' | 'n' | 'r' | 't') || unicode_escape {
                out.push(ch);
            } else {
                out.push('\\');
                out.push(ch);
            }
            continue;
        }
        if ch == '\\' && in_string {
            escaped = true;
            out.push(ch);
            continue;
        }
        if ch == '"' {
            in_string = !in_string;
            out.push(ch);
            continue;
        }
        if in_string {
            match ch {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c => out.push(c),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Maps a tool name string to a ToolType variant.
pub fn tool_type_from_name(name: &str) -> Option<ToolType> {
    ToolType::from_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open-tag literal, assembled in pieces so this file's own test payloads
    /// never carry a full tool-call-shaped string in their arguments.
    const OPEN: &str = concat!("<", "tool_call>");

    // The four shapes below are transcribed from the run that died on
    // 2026-08-22: a web search that stopped mid-question because the model
    // wrote its call slightly wrong and the parser answered with silence.

    /// MiMo in the web chat, 2026-11-02: named by `function`, with a stray
    /// `</function>` before the real close. It showed up as text and never ran.
    #[test]
    fn parse_mimo_call_with_a_stray_function_close() {
        let text = "Voy a comprobarlo.<tool_call>{\"function\": \"web_fetch\", \"arguments\": {\"max_chars\": 8000, \"prompt\": \"What is the license?\", \"url\": \"https://github.com/giantorth/AZOM\"}}</function></tool_call>Sigo.";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].name, "web_fetch");
        assert_eq!(
            calls[0].arguments["url"],
            "https://github.com/giantorth/AZOM"
        );
    }

    #[test]
    fn parse_call_missing_its_opening_brace() {
        let text = "<tool_call>\"name\": \"web_search\", \"arguments\": {\"query\": \"JST XHP50 datasheet\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "web_search");
        assert_eq!(calls[0].arguments["query"], "JST XHP50 datasheet");
    }

    #[test]
    fn parse_call_named_by_command_instead_of_name() {
        let text = "<tool_call>{\"command\": \"web_search\", \"arguments\": {\"query\": \"Hirose HL series\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "web_search");
        assert_eq!(calls[0].arguments["query"], "Hirose HL series");
    }

    #[test]
    fn parse_call_both_unbraced_and_misnamed() {
        // Verbatim shape of the call the run actually stopped on.
        let text = "<tool_call>\n<tool_call> \"command\": \"web_search\", \"arguments\": {\"max_results\": 5, \"query\": \"JST XHP50 connector 5.0mm pitch current rating\"}";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "web_search");
        assert_eq!(calls[0].arguments["max_results"], 5);
    }

    #[test]
    fn an_alias_key_never_leaks_into_the_arguments() {
        let text = "<tool_call>{\"command\": \"web_search\", \"query\": \"pitch 5mm\"}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "web_search");
        assert!(
            calls[0].arguments.get("command").is_none(),
            "the key that named the call was meant for us, not for the tool"
        );
        assert_eq!(calls[0].arguments["query"], "pitch 5mm");
    }

    #[test]
    fn an_unreadable_call_answers_with_an_error_instead_of_vanishing() {
        // Silence here is what ended the run: no calls means the turn takes
        // the natural-stop path and the whole thing halts mid-sentence.
        let text = "<tool_call>totally not json</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1, "the turn must not be left with no calls");
        assert_eq!(calls[0].name, INVALID_TOOL_NAME);
        let error = calls[0].arguments["error"].as_str().unwrap();
        assert!(
            error.contains("totally not json"),
            "the error must quote what arrived: {error}"
        );
    }

    #[test]
    fn brace_repair_leaves_prose_alone() {
        // The guard is what keeps this from swallowing words: an object body
        // opens on a quoted key and a colon, and prose does not.
        assert!(restore_object_braces("just talking about a tool_call").is_empty());
        assert!(restore_object_braces("\"quoted but no colon\"").is_empty());
        assert!(restore_object_braces("{\"name\": \"already fine\"}").is_empty());
        assert!(!restore_object_braces("\"name\": \"web_search\"").is_empty());
    }

    #[test]
    fn parse_write_file_with_literal_newlines() {
        let text = "<tool_call>{\"name\": \"write_file\", \"arguments\": {\"path\": \"hello.rs\", \"content\": \"fn main() {\n    println!(\\\"hi\\\");\n}\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        let content = calls[0].arguments["content"].as_str().unwrap();
        assert!(
            content.contains('\n'),
            "content should have newlines after repair"
        );
    }

    #[test]
    fn parse_normal_tool_call_unaffected() {
        let text =
            r#"<tool_call>{"name": "read_file", "arguments": {"path": "src/main.rs"}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
    }

    #[test]
    fn repair_preserves_escaped_sequences() {
        let input = r#"{"key": "line1\nline2"}"#;
        let repaired = repair_json_strings(input);
        // Already valid — should parse the same way
        assert_eq!(repaired, input);
    }

    #[test]
    fn parse_tool_call_with_action_close_typo() {
        let text = r#"<tool_call>{"name":"write_file","arguments":{"path":"a.txt","content":"line1\nline2"}}</tool_action>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(calls[0].arguments["content"], "line1\nline2");
    }

    #[test]
    fn parse_tool_call_with_trailing_text_inside_tags() {
        let text = r#"<tool_call>{"name":"read_file","arguments":{"path":"src/main.rs"}} and then I will inspect it</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    #[test]
    fn parse_tool_call_missing_final_object_close() {
        let text =
            r#"<tool_call>{"name":"read_file","arguments":{"path":"src/main.rs"}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    /// Qwen's text protocol wrote calls as
    /// `<function=read_file("path": "…", "limit": 400)`: the name, then a JSON
    /// object body with the braces left off. The XML parser knew
    /// `<function=name>…</function>` but not this, so three calls were lost
    /// and the member answered with prose ("Reintento con el formato
    /// correcto") and no work.
    #[test]
    fn parses_a_qwen_function_equals_call_with_parenthesised_arguments() {
        let text = r#"<function=read_file("path": "src/main.rs", "limit": 400)"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "the call must not be dropped: {calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
        assert_eq!(calls[0].arguments["limit"], 400);
    }

    /// The same shape inside the wrapper the text protocol normally uses.
    #[test]
    fn parses_a_qwen_function_equals_call_inside_a_tool_call_block() {
        let text = r#"<tool_call><function=read_file("path": "a.rs", "limit": 400)</tool_call>"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "the call must not be dropped: {calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "a.rs");
        assert_eq!(calls[0].arguments["limit"], 400);
    }

    #[test]
    fn recover_fenixpad_insert_with_unescaped_code_quotes() {
        let text = r#"<tool_call>{"name":"mcp_call","arguments":{"server_name":"fenixpad","tool_name":"insert_at_cursor","arguments":{"text":"int main() {\n    std::cout << "Distance: " << distance << std::endl;\n    return 0;\n}"}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "mcp_call");
        assert_eq!(calls[0].arguments["server_name"], "fenixpad");
        assert_eq!(calls[0].arguments["tool_name"], "insert_at_cursor");
        let inserted = calls[0].arguments["arguments"]["text"].as_str().unwrap();
        assert!(inserted.contains("std::cout << \"Distance: \""));
        assert!(inserted.contains("return 0;"));
    }

    #[test]
    fn recover_fenixpad_insert_missing_outer_brace_with_code_quotes() {
        let text = r#"<tool_call>{"name":"mcp_call","arguments":{"server_name":"fenixpad","tool_name":"insert_at_cursor","arguments":{"text":"auto s = "World";\nstd::cout << s;\n"}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        let inserted = calls[0].arguments["arguments"]["text"].as_str().unwrap();
        assert_eq!(inserted, "auto s = \"World\";\nstd::cout << s;\n");
    }

    #[test]
    fn recover_update_agent_draft_with_unescaped_quotes_in_instructions() {
        let text = "<tool_call>{\"name\":\"update_agent_draft\",\"arguments\":{\"instructions\":\"Eres SocioDigital.\nLo que NO haces:\nNo digas \"tú puedes\". Di \"esto es lo que hay, y aquí está el siguiente paso\".\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1, "expected one recovered call");
        assert_eq!(calls[0].name, "update_agent_draft");
        let instructions = calls[0].arguments["instructions"]
            .as_str()
            .expect("instructions should be a string");
        assert!(
            instructions.contains("No digas \"tú puedes\""),
            "inner quotes should be preserved: {instructions:?}"
        );
        assert!(
            instructions.contains("Di \"esto es lo que hay"),
            "second inner quote pair should be preserved: {instructions:?}"
        );
        assert!(
            instructions.contains('\n'),
            "newlines should be preserved as literal content: {instructions:?}"
        );
    }

    #[test]
    fn update_agent_draft_wellformed_quotes_unchanged() {
        let text = r#"<tool_call>{"name":"update_agent_draft","arguments":{"name":"SocioDigital","instructions":"Eres SocioDigital.\nNo digas \"tú puedes\". Di \"esto es lo que hay\".","tools":["read_file"]}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "update_agent_draft");
        assert_eq!(calls[0].arguments["name"], "SocioDigital");
        let instructions = calls[0].arguments["instructions"].as_str().unwrap();
        assert_eq!(
            instructions,
            "Eres SocioDigital.\nNo digas \"tú puedes\". Di \"esto es lo que hay\"."
        );
        assert_eq!(calls[0].arguments["tools"][0], "read_file");
    }

    #[test]
    fn recover_update_agent_draft_with_apostrophe_and_mixed_content() {
        let text = "<tool_call>{\"name\":\"update_agent_draft\",\"arguments\":{\"instructions\":\"D'accord, escucha.\nRegla: no uses la palabra \"imposible\".\nEjemplo: it's fine.\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "update_agent_draft");
        let instructions = calls[0].arguments["instructions"].as_str().unwrap();
        assert!(instructions.contains("D'accord"), "{instructions:?}");
        assert!(
            instructions.contains("no uses la palabra \"imposible\""),
            "{instructions:?}"
        );
        assert!(instructions.contains("it's fine."), "{instructions:?}");
        assert!(instructions.contains('\n'), "{instructions:?}");
    }

    // Bug: two independent is_read_only() classifiers had drifted apart —
    // blazer_common::ToolType::is_read_only() already listed KnowledgeSearch as
    // read-only, but this one (the one the web approval-gate actually calls via
    // allows_tool_without_host_approval_pure) didn't, so a plain vector search
    // required a host approval prompt like a destructive tool would.
    #[test]
    fn figma_export_writes_files_so_it_is_not_read_only() {
        assert!(!is_read_only(&ToolType::FigmaExport));
        assert!(!ToolType::FigmaExport.is_read_only());
        assert!(is_read_only(&ToolType::FigmaInspect));
    }

    #[test]
    fn knowledge_search_is_read_only() {
        assert!(is_read_only(&ToolType::KnowledgeSearch));
    }

    // Bug: the model explaining its own tool-call format (e.g. answering a
    // question about how the agent works) writes an illustrative
    // <tool_call>...</tool_call> example inside a fenced code block. The old
    // parser executed ANY <tool_call> it found, with no regard for whether it
    // was a documentation example — risking spurious tool execution if the
    // example happened to name a real tool. A <tool_call> inside an unclosed
    // ``` fence must never be executed.
    #[test]
    fn tool_call_inside_code_fence_is_not_executed() {
        let text = "Así es como llamo a una tool:\n```\n<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}</tool_call>\n```\nespero que tenga sentido";
        let calls = parse_tool_calls(text, ToolType::all());
        assert!(calls.is_empty(), "fenced example must not be executed");
    }

    #[test]
    fn real_tool_call_after_fenced_example_is_still_executed() {
        let text = "ejemplo:\n```\n<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}</tool_call>\n```\nahora de verdad: <tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a.txt\"}}</tool_call>";
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
    }

    // Mistral eats the `<` of the opening tag (17-12-2026, mistral-5-flash):
    // the reply arrives as `tool_call>{…}` with finish_reason "tool_calls",
    // no well-formed tag anywhere, and the turn ended as if the model had
    // finished. The safety net reads the mark as a call — under the guards
    // that keep prose showing the format from ever executing.
    #[test]
    fn a_call_whose_open_tag_lost_its_angle_bracket_is_read_at_a_line_start() {
        let text = r#"Voy a mirar el fichero.
tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "a.rs");
    }

    #[test]
    fn a_headless_mark_glued_to_the_end_of_the_prose_is_read() {
        // Glued means glued: no space between the prose and the mark. A
        // space separates prose that MENTIONS the mark from a call.
        let text = r#"Voy a mirar el fichero.tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "a.rs");
    }

    #[test]
    fn a_headless_mark_separated_by_a_space_is_prose_not_a_call() {
        let text = r#"Voy a mirar el fichero. tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[test]
    fn a_headless_mark_whose_close_tag_survived_is_read() {
        let text = r#"Voy a mirar.
tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}</tool_call>"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].name, "read_file");
    }

    #[test]
    fn a_headless_mark_inside_a_code_fence_is_not_executed() {
        let text = "El formato es:\n```\ntool_call>{\"name\": \"bash\", \"arguments\": {\"command\": \"ls\"}}\n```\n";
        let calls = parse_tool_calls(text, ToolType::all());
        assert!(
            calls.is_empty(),
            "fenced example must not be executed: {calls:?}"
        );
    }

    #[test]
    fn prose_that_goes_on_after_the_mark_is_not_a_call() {
        // The mark mid-sentence with prose after it is the model showing the
        // format, not calling a tool.
        let text = r#"Escribe tool_call>{"name": "bash", "arguments": {"command": "ls"}} y pulsa enter."#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[test]
    fn a_headless_mark_naming_a_tool_not_offered_is_left_as_text() {
        let text = r#"Voy a borrar todo.
tool_call>{"name": "delete_everything", "arguments": {}}"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[test]
    fn a_headless_mark_with_broken_json_is_left_as_text() {
        let text = "Nota.\ntool_call>{\"name\": \"read_file\", ";
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert!(calls.is_empty(), "{calls:?}");
    }

    #[test]
    fn a_word_ending_in_the_mark_is_not_a_call() {
        // `get_tool_call>` is prose about an identifier, never a call.
        let text = r#"Mira get_tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert!(calls.is_empty(), "{calls:?}");
    }

    // Hardening: even outside any fence, a parsed call whose name isn't
    // among the tools actually offered this turn must be dropped rather
    // than executed. This guards against the model inventing a tool name
    // (hallucination) or naming a tool that belongs to a different agent
    // profile / a stale system-prompt example.
    #[test]
    fn tool_call_outside_the_allowlist_is_refused_not_run() {
        // Replaces a test that asserted the call was DROPPED. It still must
        // not run — that part is a safety property and unchanged — but
        // dropping it left the turn with nothing to do, so it ended silently.
        // The contract changed deliberately: refuse it out loud.
        let text = r#"<tool_call>{"name":"bash","arguments":{"command":"ls"}}</tool_call>"#;
        let allowed = [ToolType::ReadFile, ToolType::WriteFile];
        let calls = parse_tool_calls(text, &allowed);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, INVALID_TOOL_NAME, "bash must not run");
        assert_eq!(calls[0].arguments["tool"], "bash");
    }

    #[test]
    fn a_parameter_written_inside_a_json_string_is_taken_back() {
        let mut args = serde_json::json!({
            "type": "html\n<parameter name=\"title\">Prueba",
            "content": "<p>x</p>"
        });
        recover_params_glued_into_strings(&mut args);
        assert_eq!(args["type"], "html");
        assert_eq!(args["title"], "Prueba");
        assert_eq!(args["content"], "<p>x</p>");
    }

    #[test]
    fn an_argument_set_properly_beats_the_one_recovered() {
        let mut args = serde_json::json!({
            "type": "html<parameter=title>Glued</parameter>",
            "title": "Proper"
        });
        recover_params_glued_into_strings(&mut args);
        assert_eq!(args["type"], "html");
        assert_eq!(args["title"], "Proper");
    }

    #[test]
    fn text_that_mentions_the_tag_arrives_untouched() {
        let content = "Los modelos a veces escriben <parameter name=\"x\">y</parameter> en el JSON";
        let mut args = serde_json::json!({ "path": "notas.md", "content": content });
        recover_params_glued_into_strings(&mut args);
        assert_eq!(args["content"], content);
        assert!(args.get("x").is_none());
    }

    #[test]
    fn xml_function_style_call_is_parsed() {
        let raw = "<function=bash><parameter=command>ls -la</parameter><parameter=description>list</parameter></function>";
        let (name, args) = parse_xml_tool_call(raw).expect("xml call parses");
        assert_eq!(name, "bash");
        assert_eq!(args["command"], "ls -la");
        assert_eq!(args["description"], "list");
    }

    #[test]
    fn xml_invoke_style_call_is_parsed() {
        let raw = r#"<function_calls><invoke name="read_file"><parameter name="path">src/main.rs</parameter></invoke></function_calls>"#;
        let (name, args) = parse_xml_tool_call(raw).expect("invoke call parses");
        assert_eq!(name, "read_file");
        assert_eq!(args["path"], "src/main.rs");
    }

    #[test]
    fn xml_call_numeric_parameters_stay_numbers() {
        let raw = r#"<function=read_file><parameter=path>f</parameter><parameter=limit>15</parameter></function>"#;
        let (_, args) = parse_xml_tool_call(raw).expect("parses");
        assert_eq!(args["limit"], serde_json::json!(15));
    }

    #[test]
    fn an_xml_payload_inside_a_tool_block_runs_instead_of_failing() {
        let xml = "<function=bash><parameter=command>git status</parameter></function>";
        let text = format!("antes {} despues", json_block(xml));
        let calls = parse_tool_calls(&text, &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(calls[0].arguments["command"], "git status");
    }

    // 2026-10-26, MiMo V2.6 Pro in text mode: one of two parallel calls came
    // as `{"function=bash>…` — a JSON opener glued onto its native XML shape,
    // without the `<`. It failed as malformed while its twin ran, so every
    // turn showed one call that worked and one red "(malformed tool_call)".
    #[test]
    fn xml_call_behind_a_stray_json_opener_is_parsed() {
        let xml = r#"{"function=bash><parameter=command>cd /tmp && for d in a b; do echo "== $d"; done</parameter><parameter=description>Look around</parameter></function>"#;
        let calls = parse_tool_calls(&json_block(xml), &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(
            calls[0].arguments["command"],
            r#"cd /tmp && for d in a b; do echo "== $d"; done"#
        );
        assert_eq!(calls[0].arguments["description"], "Look around");
    }

    // Two more MiMo spellings from the web sessions of 2026-10-20 and 10-27,
    // both turned into "could not be read" although name and arguments were
    // all there: the XML name after a space, and JSON arguments after it.
    #[test]
    fn xml_function_named_after_a_space_is_parsed() {
        let xml = "<function bash>\n<parameter name=\"command\">ls -la 2>&1 | head</parameter>\n</function>";
        let calls = parse_tool_calls(&json_block(xml), &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(calls[0].arguments["command"], "ls -la 2>&1 | head");
    }

    #[test]
    fn function_name_followed_by_json_arguments_is_parsed() {
        let raw =
            r#"<function=bash", "arguments": {"command": "cat README.md 2>&1 && echo \"done\""}}"#;
        let calls = parse_tool_calls(&json_block(raw), &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(
            calls[0].arguments["command"],
            r#"cat README.md 2>&1 && echo "done""#
        );
    }

    #[test]
    fn windows_path_with_invalid_escapes_survives_json_repair() {
        let raw = r#"{"name": "read_file", "arguments": {"path": "C:\Users\user\log.txt"}}"#;
        let calls = parse_tool_calls(&json_block(raw), &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments["path"], "C:\\Users\\user\\log.txt");
    }

    #[test]
    fn windows_path_with_lowercase_users_survives_json_repair() {
        // `\u` is only an escape when four hex digits follow it; here `\users`
        // must be kept as written, not read as a broken unicode escape. The
        // other segments avoid JSON's valid letters (b f n r t): those still
        // read as control characters, which is a separate trade-off.
        let raw = r#"{"name": "read_file", "arguments": {"path": "C:\users\user\data\log.txt"}}"#;
        let calls = parse_tool_calls(&json_block(raw), &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments["path"], "C:\\users\\user\\data\\log.txt");
    }

    /// The canonical rebuild of a persisted reply keeps the model's prose and
    /// re-renders its calls, so `strip_tool_markup` has to cut exactly what the
    /// parser acts on: not a word more, and not a tag less.
    #[test]
    fn strip_tool_markup_cuts_exactly_what_the_parser_reads() {
        let block = json_block(r#"{"name":"read_file","arguments":{"path":"a.rs"}}"#);
        // A block, with the prose either side of it, is one span.
        assert_eq!(
            strip_tool_markup(&format!("antes {block} despues"), &[ToolType::ReadFile]).as_str(),
            "antes  despues"
        );
        // Two blocks: the prose between them is prose and stays.
        assert_eq!(
            strip_tool_markup(&format!("{block}y{block}"), &[ToolType::ReadFile]).as_str(),
            "y"
        );
        // A wrapper the parser tolerates is markup too, wrapper included.
        let json = r#"{"name":"read_file","arguments":{"path":"a.rs"}}"#;
        assert_eq!(
            strip_tool_markup(
                &format!("<|tool_call>{json}</|tool_call|>"),
                &[ToolType::ReadFile],
            )
            .as_str(),
            ""
        );
        // An unterminated block swallows the rest: past the tag there is only
        // payload, which is the truncated call the parser falls back to.
        assert_eq!(
            strip_tool_markup(&format!("antes <tool_call>{json}"), &[ToolType::ReadFile]).as_str(),
            "antes "
        );
        // A lone closing tag has no block, and would reparse as one.
        assert_eq!(
            strip_tool_markup("antes</tool_call>despues", &[ToolType::ReadFile]).as_str(),
            "antesdespues"
        );
        // Nothing tag-shaped: the text is handed back untouched.
        let prose = "una respuesta normal, sin nada que quitar";
        assert_eq!(strip_tool_markup(prose, &[ToolType::ReadFile]), prose);
    }

    /// The fence rule is what keeps an EXPLANATION of the format readable once
    /// the reply is rebuilt, and what keeps the real call after it from being
    /// read as part of the example.
    #[test]
    fn strip_tool_markup_leaves_a_fenced_example_alone() {
        let block = json_block(r#"{"name":"read_file","arguments":{"path":"a.rs"}}"#);
        let example = format!("```\n{block}\n```\n");
        let text = format!("El formato es:\n{example}{block}");
        assert_eq!(
            strip_tool_markup(&text, &[ToolType::ReadFile]).as_str(),
            format!("El formato es:\n{example}").as_str()
        );
    }

    /// The headless-mark net and the strip must agree: what the parser reads
    /// as a call is cut from the text, and what it leaves as prose stays.
    #[test]
    fn strip_tool_markup_cuts_a_headless_call_the_parser_read() {
        let text = r#"Voy a mirar.
tool_call>{"name": "read_file", "arguments": {"path": "a.rs"}}"#;
        assert_eq!(
            strip_tool_markup(text, &[ToolType::ReadFile]).as_str(),
            "Voy a mirar.\n",
            "the remainder of a call that ran must not stay visible"
        );
        // A mark the parser does not read (the tool is not offered this
        // turn) is prose and stays visible.
        let not_offered = r#"Voy a borrar.
tool_call>{"name": "delete_everything", "arguments": {}}"#;
        assert_eq!(
            strip_tool_markup(not_offered, &[ToolType::ReadFile]).as_str(),
            not_offered
        );
        // A fenced example is prose and stays, exactly as with real tags.
        let fenced = "El formato es:\n```\ntool_call>{\"name\": \"bash\"}\n```\n";
        assert_eq!(strip_tool_markup(fenced, ToolType::all()).as_str(), fenced);
    }

    fn json_block(json: &str) -> String {
        format!("<tool_call>{json}</tool_call>")
    }

    /// DeepSeek-V4-Flash wraps the tag in its own special tokens and puts our
    /// JSON inside it. opencode gets pure DSML markup through native tool
    /// calling and gave up on it; through the text protocol the payload is
    /// already correct, so tolerating the envelope is the whole fix.
    #[test]
    fn a_tool_call_in_deepseeks_own_wrapper_is_parsed() {
        let text =
            "Primero verifico:\n\n\u{258c}\u{258c}<\u{258c}\u{258c}DSML\u{258c}\u{258c}tool_call>\
                    {\"name\":\"read_file\",\"arguments\":{\"path\":\"src/main.rs\"}}\
                    </\u{258c}\u{258c}DSML\u{258c}\u{258c}tool_call>";
        let calls = parse_tool_calls(
            &text.replace("\u{258c}\u{258c}<", "<"),
            &[ToolType::ReadFile],
        );
        assert_eq!(calls.len(), 1, "the wrapper must not hide the call");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    /// Only a PREFIX is tolerated, because that is what the wild produces:
    /// the tag name still has to be what closes the bracket. A suffixed shape
    /// like `<|tool_call|>` is not supported — no model has been seen emitting
    /// one, and accepting it on speculation widens the match for nothing.
    #[test]
    fn a_prefix_wrapper_parses_and_a_suffixed_one_does_not() {
        let json = r#"{"name":"read_file","arguments":{"path":"a.rs"}}"#;
        let prefixed = format!("<|tool_call>{json}</|tool_call>");
        assert_eq!(parse_tool_calls(&prefixed, &[ToolType::ReadFile]).len(), 1);

        let suffixed = format!("<|tool_call|>{json}</|tool_call|>");
        assert!(parse_tool_calls(&suffixed, &[ToolType::ReadFile]).is_empty());
    }

    /// The wrapper may only be punctuation, so a real word before the name
    /// cannot turn prose or a different tag into a tool call.
    #[test]
    fn a_word_before_the_tag_name_is_not_a_tool_call() {
        let json = r#"{"name":"read_file","arguments":{"path":"a.rs"}}"#;
        for text in [
            format!("<get_tool_call>{json}</get_tool_call>"),
            format!("<x tool_call>{json}</x tool_call>"),
            format!("the tool_call>{json}"),
        ] {
            assert!(
                parse_tool_calls(&text, &[ToolType::ReadFile]).is_empty(),
                "must not parse: {text}"
            );
        }
    }

    /// A name we do not offer used to be dropped behind a `warn!`, which left
    /// the turn with no tool calls at all — so it took the natural-stop path
    /// and ended. The model asked for something and got silence.
    #[test]
    fn an_unknown_tool_name_becomes_an_answerable_call() {
        let text = r#"<tool_call>{"name":"Search","arguments":{"q":"x"}}</tool_call>"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "the turn must still have something to run");
        assert_eq!(calls[0].name, INVALID_TOOL_NAME);
        assert_eq!(calls[0].arguments["tool"], "Search");
        assert!(calls[0].arguments["error"]
            .as_str()
            .unwrap()
            .contains("not a tool available"));
    }

    /// Case is the common miss — models write `Read` for `read_file`. Repair
    /// it rather than spending a round-trip telling them so.
    #[test]
    fn a_miscased_tool_name_is_repaired_not_rejected() {
        let text = r#"<tool_call>{"name":"Read_File","arguments":{"path":"a.rs"}}</tool_call>"#;
        let calls = parse_tool_calls(text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, ToolType::ReadFile.name());
        assert_eq!(calls[0].arguments["path"], "a.rs");
    }

    #[test]
    fn tool_call_with_name_inside_allowlist_is_kept() {
        let text = r#"<tool_call>{"name":"read_file","arguments":{"path":"a.txt"}}</tool_call>"#;
        let allowed = [ToolType::ReadFile, ToolType::WriteFile];
        let calls = parse_tool_calls(text, &allowed);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read_file");
    }

    #[test]
    fn unterminated_tool_call_still_respects_allowlist() {
        // Exercises the "unterminated" fallback branch (no closing tag). Same
        // contract change as above: refused, not silently dropped.
        let text = r#"<tool_call>{"name":"bash","arguments":{"command":"ls"}}"#;
        let allowed = [ToolType::ReadFile];
        let calls = parse_tool_calls(text, &allowed);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, INVALID_TOOL_NAME, "bash must not run");
    }

    /// A prose payload under an unterminated open tag is not a truncated call:
    /// nothing to parse, nothing to run, and the rest of the reply is NOT its
    /// payload. The parser must stay silent and the strip must keep the prose
    /// while cutting only the stray tag.
    #[test]
    fn unterminated_tag_over_prose_keeps_the_prose() {
        let prose = "My prose accidentally included a literal tag and then went on";
        let text = format!("antes {OPEN}{prose}");
        // No call the model never asked for is invented — but the turn is not
        // left silent either: the 2026-08-22 contract answers with the error.
        let calls = parse_tool_calls(&text, &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, INVALID_TOOL_NAME);
        assert!(
            calls[0].arguments["error"]
                .as_str()
                .unwrap()
                .contains(prose),
            "the error must quote what arrived"
        );
        // And the prose is NOT swallowed: the strip keeps it and only cuts
        // the stray tag.
        assert_eq!(
            strip_tool_markup(&text, &[ToolType::Bash]).as_str(),
            format!("antes {prose}")
        );
    }

    /// The real call that comes after the stray open still runs: the false
    /// open is skipped, not treated as the start of a payload that would eat
    /// the call behind it.
    #[test]
    fn a_stray_open_tag_does_not_eat_the_real_call_after_it() {
        let block = json_block(r#"{"name":"bash","arguments":{"command":"ls"}}"#);
        let text = format!("antes {OPEN}prosa accidental {block} despues");
        let calls = parse_tool_calls(&text, &[ToolType::Bash]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "bash");
        assert_eq!(
            strip_tool_markup(&text, &[ToolType::Bash]).as_str(),
            "antes prosa accidental  despues"
        );
    }
}

/// Returns true if the tool is read-only (safe to auto-approve without user confirmation).
pub fn is_read_only(tool: &ToolType) -> bool {
    matches!(
        tool,
        ToolType::ReadFile
            | ToolType::ListDir
            | ToolType::Grep
            | ToolType::Glob
            | ToolType::WebFetch
            | ToolType::WebSearch
            | ToolType::YoutubeSearch
            | ToolType::YoutubeInspect
            | ToolType::YoutubeFrames
            | ToolType::StorageRead
            | ToolType::ContactsRead
            | ToolType::GithubRead
            | ToolType::FigmaInspect
            | ToolType::MailRead
            | ToolType::ToolSearch
            | ToolType::HostCapabilities
            | ToolType::Canvas
            | ToolType::CanvasEdit
            | ToolType::KnowledgeSearch
            // Lote 246: the catalog search only reads, like web_search.
            | ToolType::FindGenerationModels
    )
}

#[cfg(test)]
mod char_boundary_tests {
    use super::*;

    #[test]
    fn an_index_inside_a_character_walks_back_to_its_start() {
        // "í" is two bytes: 1 and 2 are inside it, 0 and 3 are boundaries.
        let text = "aíb";
        assert_eq!(floor_char_boundary(text, 0), 0);
        assert_eq!(floor_char_boundary(text, 1), 1);
        assert_eq!(floor_char_boundary(text, 2), 1, "landed inside the í");
        assert_eq!(floor_char_boundary(text, 3), 3);
    }

    #[test]
    fn an_index_past_the_end_is_clamped() {
        assert_eq!(floor_char_boundary("abc", 99), 3);
    }

    #[test]
    fn a_four_byte_character_is_walked_back_from_any_offset() {
        // An emoji is the worst case: three of its four bytes are interior.
        let text = "🙂";
        for index in 0..=4 {
            let floored = floor_char_boundary(text, index);
            assert!(text.is_char_boundary(floored), "index {index} -> {floored}");
        }
    }

    #[test]
    fn accented_prose_before_a_tag_does_not_panic() {
        // The live crash, reproduced — and the arithmetic is deliberate, not a
        // sprinkle of accents and hope. An earlier version of this test put the
        // accents in a PREFIX, so the fixed 24-byte window always landed in the
        // ASCII tail and it passed even with the fix removed. It guarded
        // nothing.
        //
        // To land inside a character, a two-byte one must START at
        // `before.len() - 25`. With `before` = "á" + 22 ASCII + "<", that is
        // 2 + 22 + 1 = 25 bytes, so the window opens at byte 1 — the second
        // half of the "á".
        //
        //   thread 'tokio-rt-worker' panicked at parser.rs:397:35:
        //   start byte index 134 is not a char boundary; it is inside 'í'
        let text = format!("á{}<tool_call>{{}}</tool_call>", "a".repeat(22));
        let before_len = text.find("tool_call").expect("tag present");
        assert_eq!(
            before_len, 25,
            "the construction must put the window mid-char"
        );

        // Panics here without `floor_char_boundary`.
        let _ = find_tag(&text, false);
        let _ = find_tag(&text, true);
    }

    #[test]
    fn no_length_of_accented_prose_can_panic() {
        // Belt and braces over the arithmetic above: sweep every filler length
        // and every character width, so a future change to
        // MAX_TAG_WRAPPER_BYTES cannot quietly move the window off the case the
        // test above pins.
        for filler in 0..40 {
            for accent in ["á", "…", "🙂"] {
                for tail in 0..6 {
                    let text = format!(
                        "{}{}{}<tool_call>{{}}</tool_call>",
                        "x".repeat(filler),
                        accent,
                        "a".repeat(tail)
                    );
                    let _ = find_tag(&text, false);
                    let _ = find_tag(&text, true);
                }
            }
        }
    }

    #[test]
    fn the_tag_is_still_found_when_accents_precede_it() {
        // Not just "does not panic": it must still do its job.
        let text = "después asumiré la síntesis.<tool_call>";
        assert!(
            find_tag(text, false).is_some(),
            "an opening tag after accented prose must still be found"
        );
    }
}

#[cfg(test)]
mod envelope_repair_tests {
    use super::*;

    // Both shapes below are verbatim from a deep-research turn on 2026-08-20
    // (Ornith 1.5). Neither reached the tool, and the turn died.

    #[test]
    fn fields_written_outside_arguments_are_still_the_arguments() {
        // The model wrote `content` at the top level. We handed the tool an
        // empty object, so it reported a missing `title` — true, but not the
        // problem, and the model spent its next turn "fixing" the field we
        // named instead of the envelope that was actually wrong.
        let text =
            r##"<tool_call>{"name": "plan_write", "content": "# Alternativas"}</tool_call>"##;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "plan_write");
        assert_eq!(calls[0].arguments["content"], "# Alternativas");
        assert!(
            calls[0].arguments.get("name").is_none(),
            "`name` addresses the call, it is not one of its arguments"
        );
    }

    #[test]
    fn a_real_arguments_object_is_never_second_guessed() {
        // Only salvage when there is nothing to salvage from. A model that got
        // the envelope right must not have stray top-level keys merged in.
        let text = r#"<tool_call>{"name": "read_file", "path": "wrong.rs", "arguments": {"path": "right.rs"}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls[0].arguments["path"], "right.rs");
    }

    #[test]
    fn an_empty_arguments_object_still_means_no_arguments() {
        // `{"arguments": {}}` is a deliberate no-argument call, not a mistake
        // to repair.
        let text = r#"<tool_call>{"name": "list_dir", "arguments": {}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert!(calls[0].arguments.as_object().unwrap().is_empty());
    }

    #[test]
    fn a_doubled_open_tag_does_not_swallow_the_call() {
        // Emitted twice in the same turn: `<tool_call> <tool_call>{…}`. The
        // second tag became the payload, the JSON never parsed, and the call
        // vanished without an error anyone could see.
        let text = r#"<tool_call> <tool_call>{"name": "plan_read", "arguments": {"filename": "p.md"}}</tool_call>"#;
        let calls = parse_tool_calls(text, ToolType::all());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "plan_read");
        assert_eq!(calls[0].arguments["filename"], "p.md");
    }
}

#[cfg(test)]
mod dsml_tests {
    use super::*;
    use blazer_common::tools::ToolType;

    /// The DSML marks carry the fullwidth bar U+FF5C — a control token of the
    /// model's own template — and in this file it is written only as the
    /// escape, never as the character itself.
    const B: &str = "\u{FF5C}";

    /// The shape the provider really returned (deepseek-v4.1-flash,
    /// 2026-11-15): a space between the mark and the tag name, and the close
    /// tag's slash right after the `<`.
    fn tag(name: &str, attrs: &str) -> String {
        format!("<{B}DSML{B} {name}{attrs}>")
    }

    fn close(name: &str) -> String {
        format!("</{B}DSML{B} {name}>")
    }

    fn text_param(name: &str, value: &str) -> String {
        format!(
            "{}{value}{}",
            tag("parameter", &format!(" name=\"{name}\" string=\"true\"")),
            close("parameter")
        )
    }

    fn json_param(name: &str, value: &str) -> String {
        format!(
            "{}{value}{}",
            tag("parameter", &format!(" name=\"{name}\"")),
            close("parameter")
        )
    }

    fn invoke(name: &str, params: &str) -> String {
        format!(
            "{}{params}{}",
            tag("invoke", &format!(" name=\"{name}\"")),
            close("invoke")
        )
    }

    fn calls(inner: &str) -> String {
        format!("{}{inner}{}", tag("calls", ""), close("calls"))
    }

    /// The reply kept from that run: one essay written and then counted, in a
    /// single wrapper, with the text parameters marked `string="true"`.
    fn the_sighting() -> String {
        let write = invoke(
            "write_file",
            &format!(
                "{}{}",
                text_param("path", "/tmp/blazer-demo/ensayo-el-mar.md"),
                text_param("content", "# El mar\n\nEl mar es la frontera más honesta.")
            ),
        );
        let count = invoke(
            "bash",
            &format!(
                "{}{}",
                text_param(
                    "command",
                    "cd /tmp/blazer-demo && sed '1d' ensayo-el-mar.md | wc -w"
                ),
                text_param("description", "Cuento las palabras sin contar el título")
            ),
        );
        calls(&format!("{write}{count}"))
    }

    #[test]
    fn the_dsml_block_form_runs_its_calls() {
        let text = format!(
            "Escribo el ensayo y compruebo el recuento.\n{}",
            the_sighting()
        );
        let calls = parse_tool_calls(&text, &[ToolType::WriteFile, ToolType::Bash]);
        assert_eq!(calls.len(), 2, "the DSML block is a call: {calls:?}");
        assert_eq!(calls[0].name, "write_file");
        assert_eq!(
            calls[0].arguments["path"],
            "/tmp/blazer-demo/ensayo-el-mar.md"
        );
        assert_eq!(
            calls[0].arguments["content"],
            "# El mar\n\nEl mar es la frontera más honesta."
        );
        assert_eq!(calls[1].name, "bash");
        assert_eq!(
            calls[1].arguments["command"],
            "cd /tmp/blazer-demo && sed '1d' ensayo-el-mar.md | wc -w"
        );
    }

    #[test]
    fn a_text_parameter_is_literal_and_a_plain_one_is_json() {
        let call = invoke(
            "bash",
            &text_param("command", "printf '%s' \"{\\\"n\\\": 1}\""),
        );
        let calls = parse_tool_calls(&call, &[ToolType::Bash]);
        assert_eq!(
            calls[0].arguments["command"], "printf '%s' \"{\\\"n\\\": 1}\"",
            "string=\"true\" is text, never a JSON value"
        );

        let call = invoke(
            "read_file",
            &format!(
                "{}{}",
                json_param("limit", "400"),
                text_param("path", "a/b.rs")
            ),
        );
        let calls = parse_tool_calls(&call, &[ToolType::ReadFile]);
        assert_eq!(
            calls[0].arguments["limit"], 400,
            "bare numbers stay numbers"
        );
        assert_eq!(calls[0].arguments["path"], "a/b.rs");
    }

    #[test]
    fn the_plain_bar_spelling_runs_too() {
        let text = the_sighting().replace(B, "|");
        let calls = parse_tool_calls(&text, &[ToolType::WriteFile, ToolType::Bash]);
        assert_eq!(
            calls.len(),
            2,
            "a normalised mark is the same mark: {calls:?}"
        );
        assert_eq!(calls[0].name, "write_file");
    }

    #[test]
    fn a_tag_whose_angle_bracket_the_stream_ate_still_runs() {
        let text = format!(
            "trabajo con lo que hay:\n{B}DSML{B} invoke name=\"read_file\">\
             {B}DSML{B} parameter name=\"path\" string=\"true\">src/main.rs/{B}DSML{B} parameter>"
        );
        let calls = parse_tool_calls(&text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "a trimmed head is still a call: {calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/main.rs");
    }

    #[test]
    fn a_block_the_stream_cut_still_runs_with_what_arrived() {
        let text = format!(
            "{}{}src/ma",
            tag("invoke", " name=\"read_file\""),
            tag("parameter", " name=\"path\" string=\"true\"")
        );
        let calls = parse_tool_calls(&text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1, "a truncated call still runs: {calls:?}");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments["path"], "src/ma");
    }

    #[test]
    fn a_wrapper_with_no_readable_invoke_answers_with_an_error() {
        let text = format!("Termino aquí.\n{}", tag("calls", ""));
        let calls = parse_tool_calls(&text, &[ToolType::Bash]);
        assert_eq!(calls.len(), 1, "never silence: {calls:?}");
        assert_eq!(calls[0].name, INVALID_TOOL_NAME);
        let error = calls[0].arguments["error"].as_str().unwrap();
        assert!(error.contains("DSML"), "{error}");
        assert!(error.contains("Write it again"), "{error}");
    }

    #[test]
    fn an_invoke_without_a_name_answers_with_an_error() {
        let text = format!("{}\n{}", tag("invoke", ""), text_param("path", "a.rs"));
        let calls = parse_tool_calls(&text, &[ToolType::ReadFile]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, INVALID_TOOL_NAME);
    }

    #[test]
    fn a_parameter_without_a_name_answers_with_an_error() {
        let text = invoke(
            "write_file",
            &format!(
                "{}{}",
                text_param("path", "a.rs"),
                format!(
                    "{}{}",
                    tag("parameter", " string=\"true\""),
                    close("parameter")
                )
            ),
        );
        let calls = parse_tool_calls(&text, &[ToolType::WriteFile]);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, INVALID_TOOL_NAME, "half a call never runs");
    }

    #[test]
    fn prose_that_names_the_marks_is_not_a_call() {
        let text = "contestó con su marcado DSML y el turno terminó sin ejecutar nada".to_string();
        let calls = parse_tool_calls(&text, &[ToolType::Bash]);
        assert!(calls.is_empty());
    }

    #[test]
    fn a_fenced_example_is_not_a_call() {
        let text = format!("ejemplo:\n```\n{}\n```\nlisto", the_sighting());
        let calls = parse_tool_calls(&text, &[ToolType::WriteFile, ToolType::Bash]);
        assert!(calls.is_empty(), "a fenced example is never a call");
    }

    #[test]
    fn the_canonical_rebuild_cuts_the_markup_it_read() {
        let text = format!("antes {} después", the_sighting());
        let calls = parse_tool_calls(&text, &[ToolType::WriteFile, ToolType::Bash]);
        assert_eq!(calls.len(), 2);
        let stripped = strip_tool_markup(&text, &[ToolType::WriteFile, ToolType::Bash]);
        assert_eq!(stripped, "antes  después");
    }
}
