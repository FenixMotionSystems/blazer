use crate::protocol::AgentMessage;

#[derive(PartialEq)]
enum ParseState {
    Normal,
    InThink,
    InToolCall,
    /// Inside a `<tool_result>…</tool_result>` block the MODEL echoed into its
    /// visible answer (some templates — mimo/opencode-go — restate the fed-back
    /// tool results verbatim). The real results already render as tool cards,
    /// so the echo is dropped like a tool-call payload.
    InEchoedToolResult,
}

/// Stateful parser that:
///   • routes <think>…</think>       → ThinkingChunk  (shown in collapsible block)
///   • routes <tool_call>…</tool_call> → dropped       (already processed by agent)
///   • everything else               → ResponseChunk
/// Handles tags split across multiple tokens via a pending buffer.
pub(super) struct ThinkingParser {
    /// See `with_prose_tool_calls`.
    prose_tool_calls: bool,
    pending: String,
    state: ParseState,
    /// True once the leading reasoning phase is over — i.e. visible answer
    /// content has been emitted, or a `<think>` block has already closed. A
    /// `<think>` is only honored as a reasoning-block delimiter before this
    /// flips; afterwards it's literal answer content (e.g. the model writing
    /// `<think>` as an example when explaining an agent's format). Without this,
    /// a literal `<think>` mid-answer swallowed the rest of the answer into the
    /// hidden thinking block. `<tool_call>` is always honored regardless.
    answer_started: bool,
    /// True if an odd number of ``` fence markers have been consumed so far,
    /// i.e. we're currently inside an unclosed markdown code fence. A model
    /// illustrating its own tag format (e.g. explaining how tool calls work)
    /// wraps the example in a fence; genuine <think>/<tool_call> delimiters
    /// emitted for real are never fenced. So a tag found while this is true
    /// is literal text, not a real delimiter.
    in_code_fence: bool,
    /// P11 — once we've emitted the early `ToolCallPending { name }` for the
    /// current `<tool_call>` block, this is true so we don't spam the
    /// client. Resets when the block closes (or never opens) so a later
    /// `<tool_call>` in the same stream still announces.
    pending_announced: bool,
    /// While swallowing a `<tool_call>` block: are we inside a JSON string?
    /// and is the current byte escaped? The `sub_agent_resume` message
    /// contains a literal `</tool_call>` inside a string; closing at the
    /// first occurrence cut the payload there and spilled the rest onto the
    /// screen. State persists across chunks because the parser drops the
    /// bytes it has scanned.
    tool_call_in_string: bool,
    tool_call_escape: bool,
}

impl ThinkingParser {
    pub(super) fn new() -> Self {
        Self::with_prose_tool_calls(true)
    }

    /// When false, tool-call markup in the stream is prose like any
    /// other: nothing is routed, dropped or cut at a tool tag. Native
    /// tool-calling turns use this — their calls arrive through the
    /// API, so a literal tag in the text can only be the model
    /// writing about the format, and swallowing the rest of the reply
    /// after it (2026-10-21, thinking cut mid-sentence at a tag
    /// mention) is never right.
    pub(super) fn with_prose_tool_calls(prose_tool_calls: bool) -> Self {
        Self {
            prose_tool_calls,
            pending: String::new(),
            state: ParseState::Normal,
            answer_started: false,
            in_code_fence: false,
            pending_announced: false,
            tool_call_in_string: false,
            tool_call_escape: false,
        }
    }

    /// Toggles `in_code_fence` for each ``` marker in `text`, a chunk that's
    /// about to be finalized (emitted or otherwise consumed from `pending`).
    fn apply_fence_toggles(&mut self, text: &str) {
        if text.matches("```").count() % 2 == 1 {
            self.in_code_fence = !self.in_code_fence;
        }
    }

    pub(super) fn feed(&mut self, token: &str) -> Vec<AgentMessage> {
        self.pending.push_str(token);
        let mut out = Vec::new();
        loop {
            match self.state {
                ParseState::Normal => {
                    // Only treat <think> as a reasoning delimiter during the
                    // leading phase. Once the answer has started (or a think
                    // block already closed), a <think> is literal content.
                    // <tool_call> is always honored.
                    // Honor <think> only at the leading position: the answer
                    // hasn't started in a previous chunk (answer_started) AND no
                    // non-whitespace content precedes it in the current buffer.
                    // Reasoning models emit <think> first, before the answer — a
                    // <think> with content before it is literal (e.g. the model
                    // writing "<think>" as an example while explaining a format).
                    let tp = if self.answer_started {
                        None
                    } else {
                        self.pending
                            .find("<think>")
                            .filter(|&pos| self.pending[..pos].trim().is_empty())
                    };
                    // With `prose_tool_calls` off the tags are prose like any
                    // other (see `with_prose_tool_calls`): not searched for,
                    // never routed, never cut.
                    let cp = if self.prose_tool_calls {
                        self.pending.find("<tool_call>")
                    } else {
                        None
                    };
                    let rp = if self.prose_tool_calls {
                        self.pending.find("<tool_result>")
                    } else {
                        None
                    };
                    let earliest = [
                        tp.map(|p| (p, "<think>", ParseState::InThink)),
                        cp.map(|p| (p, "<tool_call>", ParseState::InToolCall)),
                        rp.map(|p| (p, "<tool_result>", ParseState::InEchoedToolResult)),
                    ]
                    .into_iter()
                    .flatten()
                    .min_by_key(|(p, _, _)| *p);
                    match earliest {
                        None => {
                            // Hold back a potential partial tag at the tail. Only
                            // hold a partial <think> while we'd still honor one.
                            // Also hold back a partial ``` fence marker so fence
                            // toggles are always computed on a complete marker.
                            let tags: &[&str] = match (self.prose_tool_calls, self.answer_started) {
                                (false, true) => &["```"],
                                (false, false) => &["<think>", "```"],
                                (true, true) => &["<tool_call>", "<tool_result>", "```"],
                                (true, false) => {
                                    &["<think>", "<tool_call>", "<tool_result>", "```"]
                                }
                            };
                            let hold = max_suffix_prefix(&self.pending, tags);
                            let safe = self.pending.len() - hold;
                            if safe > 0 {
                                let chunk = self.pending[..safe].to_string();
                                self.apply_fence_toggles(&chunk);
                                if !chunk.trim().is_empty() {
                                    self.answer_started = true;
                                }
                                out.push(AgentMessage::ResponseChunk(chunk));
                                self.pending = self.pending[safe..].to_string();
                            }
                            break;
                        }
                        Some((pos, tag, next)) => {
                            // Owned copy: `apply_fence_toggles` needs &mut self,
                            // so it cannot borrow self.pending directly.
                            let pending_prefix = self.pending[..pos].to_string();
                            self.apply_fence_toggles(&pending_prefix);
                            if self.in_code_fence {
                                // Inside an unclosed code fence: this tag is a
                                // literal example (e.g. the model illustrating
                                // its own tool-call format), not a real
                                // delimiter. Emit through it as plain text and
                                // keep scanning for a real occurrence.
                                let consumed_end = pos + tag.len();
                                let chunk = self.pending[..consumed_end].to_string();
                                if !chunk.trim().is_empty() {
                                    self.answer_started = true;
                                }
                                out.push(AgentMessage::ResponseChunk(chunk));
                                self.pending = self.pending[consumed_end..].to_string();
                                continue;
                            }
                            if pos > 0 {
                                let chunk = self.pending[..pos].to_string();
                                if !chunk.trim().is_empty() {
                                    self.answer_started = true;
                                }
                                out.push(AgentMessage::ResponseChunk(chunk));
                            }
                            self.pending = self.pending[pos + tag.len()..].to_string();
                            if next == ParseState::InToolCall {
                                self.tool_call_in_string = false;
                                self.tool_call_escape = false;
                            }
                            self.state = next;
                        }
                    }
                }
                ParseState::InThink => {
                    if let Some(pos) = self.pending.find("</think>") {
                        if pos > 0 {
                            out.push(AgentMessage::ThinkingChunk(self.pending[..pos].to_string()));
                        }
                        self.pending = self.pending[pos + "</think>".len()..].to_string();
                        self.state = ParseState::Normal;
                        // Leading reasoning phase is over — any later <think> is
                        // literal answer content, not a new reasoning block.
                        self.answer_started = true;
                    } else {
                        // Check if the LLM forgot to close </think> but started a tool call
                        let tc = if self.prose_tool_calls {
                            self.pending.find("<tool_call>")
                        } else {
                            None
                        };
                        let ta = if self.prose_tool_calls {
                            self.pending.find("<tool_action>")
                        } else {
                            None
                        };
                        if let Some(pos_tool) = tc.or(ta) {
                            if pos_tool > 0 {
                                out.push(AgentMessage::ThinkingChunk(
                                    self.pending[..pos_tool].to_string(),
                                ));
                            }
                            self.pending = self.pending[pos_tool..].to_string();
                            self.state = ParseState::Normal;
                            continue;
                        }

                        let hold = suffix_prefix_len(&self.pending, "</think>");
                        let safe = self.pending.len() - hold;
                        if safe > 0 {
                            out.push(AgentMessage::ThinkingChunk(
                                self.pending[..safe].to_string(),
                            ));
                            self.pending = self.pending[safe..].to_string();
                        }
                        break;
                    }
                }
                ParseState::InToolCall => {
                    // P11 — try to extract the tool name from the
                    // partial block. The model emits
                    //   `<tool_call>{"name": "X", "arguments": …}`
                    // so the name is in the first ~30 chars after
                    // the opening tag. We scan the current pending
                    // buffer (only inside this tool call, NOT the
                    // whole stream) for the first `"name"` key, then
                    // pull the string value with a small manual
                    // scanner — no JSON parsing, the block is half-
                    // formed by definition.
                    //
                    // We must NOT trim the buffer before the name
                    // arrives, otherwise the partial bytes we need
                    // to scan are gone. So while `pending_announced`
                    // is false we keep `self.pending` intact and
                    // only `break` out of the loop. After the
                    // announcement we can drop bytes safely (the
                    // memory-hygiene path below).
                    if !self.pending_announced {
                        if let Some(name) = extract_partial_tool_name(&self.pending) {
                            out.push(AgentMessage::ToolCallPending { name });
                            self.pending_announced = true;
                            // Fall through to the normal drop path
                            // now that the name is captured.
                        } else {
                            // Name not yet visible — hold the buffer
                            // verbatim and wait for more bytes.
                            break;
                        }
                    }
                    if let Some(pos) = self.tool_call_close_position() {
                        // drop tool_call content silently
                        self.pending = self.pending[pos + "</tool_call>".len()..].to_string();
                        self.state = ParseState::Normal;
                        // Ready to announce the NEXT tool call.
                        self.pending_announced = false;
                    } else {
                        // drop what we can, hold back possible partial closing tag
                        let hold = suffix_prefix_len(&self.pending, "</tool_call>");
                        let safe = self.pending.len() - hold;
                        if safe > 0 {
                            self.pending = self.pending[safe..].to_string();
                        }
                        break;
                    }
                }
                ParseState::InEchoedToolResult => {
                    if let Some(pos) = self.pending.find("</tool_result>") {
                        // drop the echoed result silently — the real result
                        // already renders as a tool card
                        self.pending = self.pending[pos + "</tool_result>".len()..].to_string();
                        self.state = ParseState::Normal;
                    } else {
                        let hold = suffix_prefix_len(&self.pending, "</tool_result>");
                        let safe = self.pending.len() - hold;
                        if safe > 0 {
                            self.pending = self.pending[safe..].to_string();
                        }
                        break;
                    }
                }
            }
        }
        out
    }

    /// Byte position of the `</tool_call>` that closes the block: the first
    /// one OUTSIDE a JSON string. A closing tag inside the arguments (the
    /// resume message's literal example) is data, not markup.
    ///
    /// Advances `tool_call_in_string` / `tool_call_escape` as it scans, so a
    /// block split across chunks is still read as one string. The caller drops
    /// the scanned bytes; the state survives because it is on `self`.
    fn tool_call_close_position(&mut self) -> Option<usize> {
        let bytes = self.pending.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if self.tool_call_in_string {
                match bytes[index] {
                    b'\\' if !self.tool_call_escape => {
                        self.tool_call_escape = true;
                    }
                    b'"' if !self.tool_call_escape => {
                        self.tool_call_in_string = false;
                    }
                    _ => {
                        self.tool_call_escape = false;
                    }
                }
                index += 1;
                continue;
            }
            if bytes[index] == b'"' {
                self.tool_call_in_string = true;
                index += 1;
                continue;
            }
            if bytes[index..].starts_with(b"</tool_call>") {
                return Some(index);
            }
            index += 1;
        }
        None
    }

    pub(super) fn flush(&mut self) -> Vec<AgentMessage> {
        if self.pending.is_empty() {
            return vec![];
        }
        let content = std::mem::take(&mut self.pending);
        match self.state {
            ParseState::Normal => vec![AgentMessage::ResponseChunk(content)],
            ParseState::InThink => vec![AgentMessage::ThinkingChunk(content)],
            ParseState::InToolCall => vec![], // drop incomplete tool call
            ParseState::InEchoedToolResult => vec![], // drop incomplete echoed result
        }
    }
}

/// The part of a stored assistant turn a person should see: what the live
/// stream showed, with `<tool_call>` payloads and echoed tool results dropped
/// (their real counterparts render as tool cards) and reasoning left out (it
/// is stored apart). Runs the same parser as the stream, so fenced examples
/// of the tags survive exactly as they did live.
pub fn visible_answer_text(content: &str) -> String {
    let mut parser = ThinkingParser::new();
    let mut messages = parser.feed(content);
    messages.extend(parser.flush());
    let visible: String = messages
        .into_iter()
        .filter_map(|message| match message {
            AgentMessage::ResponseChunk(text) => Some(text),
            _ => None,
        })
        .collect();
    // The model writes `\n\n<tool_call>` before each call; hiding the calls
    // left those newlines under the answer as blank lines. The stored text is
    // untouched (it is the cache prefix); only what is shown ends where the
    // prose ends.
    drop_echoed_call_arguments(&visible.trim_end().to_string())
}

/// A call's arguments are not prose. Some endpoints stream them in the reply's
/// own `content` as well as in `tool_calls`, and the card below the answer
/// already shows them: a turn that ended in a line with `{}` alone (Ember on
/// OpenRouter, 08-12) was reading its own call out loud.
///
/// Only the EMPTY object goes, and only as a line of its own under prose: an
/// object with fields is text the model chose to write, and a reply that is
/// nothing but `{}` is the reply.
fn drop_echoed_call_arguments(visible: &str) -> String {
    let trimmed = visible.trim_end();
    let Some(body) = trimmed.strip_suffix("{}") else {
        return trimmed.to_string();
    };
    // Spaces or tabs may sit between the line break and the object; a newline
    // is what makes it a line of its own rather than the tail of a sentence.
    let before = body.trim_end_matches([' ', '\t']);
    if before.is_empty() {
        // Nothing above it: the object IS the answer.
        return trimmed.to_string();
    }
    if !before.ends_with('\n') {
        return trimmed.to_string();
    }
    before.trim_end().to_string()
}

/// Largest suffix-prefix overlap across multiple candidate tags.
fn max_suffix_prefix(s: &str, tags: &[&str]) -> usize {
    tags.iter()
        .map(|t| suffix_prefix_len(s, t))
        .max()
        .unwrap_or(0)
}

/// How many bytes at the end of `s` match a prefix of `tag`.
fn suffix_prefix_len(s: &str, tag: &str) -> usize {
    let sb = s.as_bytes();
    let tb = tag.as_bytes();
    for len in (1..=tag.len().min(s.len())).rev() {
        if sb[sb.len() - len..] == tb[..len] {
            return len;
        }
    }
    0
}

/// P11 — pull the `"name"` value out of a partial tool-call block,
/// returning the tool name when the buffer is far enough along to
/// show it. The block is *not* valid JSON by the time we look at it
/// (the model is still streaming the args), so we don't try to parse
/// it — just locate the first `"name"` key and read the string
/// value. Returns `None` until enough bytes have arrived for the
/// name to be visible.
fn extract_partial_tool_name(buf: &str) -> Option<String> {
    // Lenient: find the first occurrence of `"name"` (with
    // optional surrounding whitespace). The key is the first
    // property in the canonical mimo/opencode-go template, so
    // hitting it in the first ~30 bytes of the block is the
    // common case.
    let bytes = buf.as_bytes();
    let needle = b"\"name\"";
    let key_pos = bytes.windows(needle.len()).position(|w| w == needle)?;
    // After the key we expect `: "value"`. Skip whitespace and the colon.
    let mut i = key_pos + needle.len();
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b':' {
        return None;
    }
    i += 1;
    while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    // Read until the closing quote. The name is a JSON string,
    // so backslash-escapes are possible — handle them so an
    // escaped quote in the name doesn't truncate it.
    let start = i;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if i + 1 < bytes.len() => i += 2,
            b'"' => return Some(buf[start..i].to_string()),
            _ => i += 1,
        }
    }
    // Closing quote not yet visible — the buffer is just too
    // short. Return None and let the next chunk try again.
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentMessage;

    // Live bug (2026-09-23): after the TUI rebuilt its transcript from the
    // JSONL (emergency / micro compaction), text-protocol turns showed their
    // raw `<tool_call>{…}</tool_call>` payloads — the stored assistant text
    // keeps them, and only the live stream used to strip them.
    #[test]
    fn visible_answer_text_drops_tool_call_payloads_like_the_live_stream() {
        assert_eq!(
            visible_answer_text(
                "<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"a\"}}</tool_call>"
            ),
            ""
        );
        assert_eq!(
            visible_answer_text("Listo. <tool_call>{\"name\":\"bash\"}</tool_call>"),
            "Listo."
        );
    }

    #[test]
    fn visible_answer_text_keeps_a_fenced_example_of_the_tag() {
        let example = "ejemplo:\n```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```\nfin";
        assert_eq!(visible_answer_text(example), example);
    }

    /// 08-12: the answer of a turn that called a tool ended in a line with `{}`
    /// alone, right above the tool card. Those are the call's arguments, echoed
    /// in the reply's own content — the card already shows them, so they are
    /// not part of what the person is being told.
    #[test]
    fn visible_answer_text_drops_a_trailing_echo_of_the_call_arguments() {
        assert_eq!(
            visible_answer_text("Voy a buscar en la web.\n\n{}"),
            "Voy a buscar en la web."
        );
        assert_eq!(
            visible_answer_text("Voy a buscar en la web.\n\n  {}  \n"),
            "Voy a buscar en la web."
        );
        // A JSON object with something in it is prose until the block says
        // otherwise: only the empty object is noise.
        assert_eq!(
            visible_answer_text("Voy a buscar.\n\n{\"query\": \"x\"}"),
            "Voy a buscar.\n\n{\"query\": \"x\"}"
        );
        // An answer that IS the object is the answer: nobody asked for the
        // empty one, but guessing it is noise would eat a real reply.
        assert_eq!(visible_answer_text("{}"), "{}");
    }

    /// The stored text carries the newlines the model wrote before each call:
    /// with six calls it ended in seven, and hiding the calls left seven blank
    /// lines under the answer. Visible text ends where the prose ends.
    #[test]
    fn visible_answer_text_leaves_no_blank_lines_before_hidden_tool_calls() {
        let stored = "mientras leo el plan de diseño y las reglas del repo.\n\n\n\n\n\n\n\
             <tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"a\"}}</tool_call>\
             <tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"b\"}}</tool_call>";
        assert_eq!(
            visible_answer_text(stored),
            "mientras leo el plan de diseño y las reglas del repo."
        );
    }

    /// The `sub_agent_resume` message carries a literal example inside a JSON
    /// string. Closing the block at the first `</tool_call>` closed at the one
    /// INSIDE the string and the rest of the call spilled onto the screen.
    #[test]
    fn a_tool_call_block_closes_outside_its_json_strings() {
        let stored = "<tool_call>{\"name\": \"sub_agent_resume\", \"arguments\": \
            {\"message\": \"Ejemplo: <tool_call>{\\\"name\\\": \\\"read_file\\\"}</tool_call> \
            no pegues ficheros enteros.\", \"attach\": \"standalone\"}}</tool_call>";
        assert_eq!(
            visible_answer_text(stored),
            "",
            "the whole call is hidden, nested closing tag included"
        );
    }

    fn joined_response(all: &[AgentMessage]) -> String {
        all.iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect()
    }

    // Live repro (web, 2026-07-08, mimo-v2.5/opencode-go): after tool results
    // are fed back as history, the model ECHOES them into its visible answer
    // wrapped in its template's <tool_result>…</tool_result> tags — the user
    // saw raw result JSON duplicated inside the reply (the real results
    // already render as tool cards). Echoed blocks must be stripped from the
    // visible stream, same as <tool_call> payloads.
    #[test]
    fn echoed_tool_result_blocks_are_stripped() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed(
            "Perfecto. <tool_result>\nCommand ran successfully.\n</tool_result> Listo, publicado.",
        ));
        all.extend(p.flush());
        let visible = joined_response(&all);
        assert!(!visible.contains("Command ran successfully"));
        assert!(visible.contains("Perfecto."));
        assert!(visible.contains("Listo, publicado."));
    }

    #[test]
    fn echoed_tool_result_split_across_chunks_is_stripped() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("hola <tool_res"));
        all.extend(p.feed("ult>{\"secreto\":1}</tool_re"));
        all.extend(p.feed("sult> adiós"));
        all.extend(p.flush());
        let visible = joined_response(&all);
        assert!(!visible.contains("secreto"));
        assert!(visible.contains("hola"));
        assert!(visible.contains("adiós"));
    }

    #[test]
    fn tool_result_inside_code_fence_is_literal() {
        // A model ILLUSTRATING the format inside a fence keeps its example.
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("mira:\n```\n<tool_result>ejemplo</tool_result>\n```\nfin"));
        all.extend(p.flush());
        let visible = joined_response(&all);
        assert!(visible.contains("<tool_result>ejemplo</tool_result>"));
        assert!(visible.contains("fin"));
    }

    #[test]
    fn unterminated_tool_result_is_dropped_on_flush() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("ok <tool_result>a medias sin cerrar"));
        all.extend(p.flush());
        let visible = joined_response(&all);
        assert!(visible.contains("ok"));
        assert!(!visible.contains("a medias"));
    }

    #[test]
    fn plain_text_passthrough() {
        let mut p = ThinkingParser::new();
        let out = p.feed("hello world");
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], AgentMessage::ResponseChunk(s) if s == "hello world"));
    }

    #[test]
    fn leading_think_block_routes_to_thinking_chunk() {
        // Reasoning comes first (leading position), then the answer.
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("<think>reasoning</think> after"));
        all.extend(p.flush());
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(s) if s == "reasoning")));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " after")));
    }

    #[test]
    fn leading_whitespace_before_think_still_thinks() {
        // A blank line before the leading <think> must not count as "answer
        // started".
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("  \n<think>reasoning</think>answer"));
        all.extend(p.flush());
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(s) if s == "reasoning")));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "answer")));
    }

    // Bug: a literal <think> in the visible answer (e.g. the model explaining an
    // agent's reasoning format, or discussing DeepResearch) was treated as a
    // real reasoning delimiter and swallowed the rest of the answer into the
    // hidden thinking block. Now, once the answer has started, a <think> is
    // literal content.
    #[test]
    fn literal_think_after_answer_content_single_chunk() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("hola esto es un ejemplo <think> si sigues leyendo está bien"));
        all.extend(p.flush());
        // Nothing routed to thinking.
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(_))));
        // The full text — including the literal <think> and everything after —
        // stays visible.
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            visible,
            "hola esto es un ejemplo <think> si sigues leyendo está bien"
        );
    }

    #[test]
    fn literal_think_after_answer_content_across_tokens() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("hola "));
        all.extend(p.feed("<think>secret</think> more"));
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(_))));
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(visible, "hola <think>secret</think> more");
    }

    #[test]
    fn tool_call_still_dropped_after_answer_content() {
        // The <think> guard must not affect <tool_call>, which is always honored.
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("doing it <tool_call>{\"name\":\"bash\"}</tool_call> done"));
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s.contains("<tool_call>"))));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "doing it ")));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " done")));
    }

    #[test]
    fn tool_call_is_dropped() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("start <tool_call>{\"name\":\"bash\"}</tool_call> end"));
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s.contains("<tool_call>"))));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "start ")));
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " end")));
    }

    #[test]
    fn split_across_tokens() {
        // A leading think block whose tags are split across feed() calls still
        // routes correctly (exercises the chunk-boundary partial-tag holdback).
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("<thi"));
        all.extend(p.feed("nk>think"));
        all.extend(p.feed("ing</thi"));
        all.extend(p.feed("nk> end"));
        all.extend(p.flush());
        // Thinking may arrive as several chunks across feed() calls — concatenate.
        let thinking: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ThinkingChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(thinking, "thinking");
        assert!(all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " end")));
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s.contains("think"))));
    }

    #[test]
    fn suffix_prefix_len_basic() {
        assert_eq!(suffix_prefix_len("hello <think>", "<think>"), 7);
        assert_eq!(suffix_prefix_len("hello", "<think>"), 0);
        assert_eq!(suffix_prefix_len("abc", "abcdef"), 3);
    }

    // Bug: the model explaining its own tool-call format writes an
    // illustrative `<tool_call>...</tool_call>` example inside a fenced code
    // block. The old parser honored <tool_call> unconditionally and silently
    // dropped it, leaving a visible hole in the answer. A <tool_call> (or
    // leading <think>) inside an unclosed ``` fence is never a real
    // delimiter — genuine ones are never fenced by the model — so it must
    // pass through as literal text instead.
    #[test]
    fn tool_call_inside_code_fence_is_literal() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(
            p.feed("Aquí un ejemplo:\n```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```\nfin"),
        );
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(_))));
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            visible,
            "Aquí un ejemplo:\n```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```\nfin"
        );
    }

    #[test]
    fn real_tool_call_after_fenced_example_still_dropped() {
        // The fenced example is literal, but a genuine, unfenced <tool_call>
        // right after the closing fence must still be honored and dropped.
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed(
            "ejemplo:\n```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```\nahora sí: <tool_call>{\"name\":\"real\"}</tool_call> listo",
        ));
        all.extend(p.flush());
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(visible.contains("```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```"));
        assert!(!visible.contains("\"name\":\"real\""));
        assert!(visible.ends_with(" listo"));
    }

    #[test]
    fn leading_think_inside_code_fence_is_literal() {
        // A <think> in a fenced example before any real answer content must
        // not be treated as a reasoning-block delimiter.
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("```\n<think>ejemplo</think>\n```\nrespuesta"));
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ThinkingChunk(_))));
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(visible, "```\n<think>ejemplo</think>\n```\nrespuesta");
    }

    #[test]
    fn fence_markers_split_across_tokens_still_detected() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("code: ``"));
        all.extend(p.feed("`\n<tool_call>{\"name\":\"x\"}</tool_call>\n``"));
        all.extend(p.feed("`\nend"));
        all.extend(p.flush());
        let visible: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            visible,
            "code: ```\n<tool_call>{\"name\":\"x\"}</tool_call>\n```\nend"
        );
    }

    // P11 — the partial tool name is announced as soon as it's
    // visible in the streamed block. This is the entire point: the
    // user sees "preparando swarm_spawn…" while the model is still
    // typing the giant arguments JSON.
    #[test]
    fn partial_tool_name_is_announced_as_soon_as_it_appears() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        // Simulate the model streaming the tool call in small
        // chunks: opening tag, partial JSON with name visible,
        // more JSON, closing tag.
        all.extend(p.feed("<tool_call>{\"na"));
        all.extend(p.feed("me\": \"swarm_spawn\", \"arguments"));
        all.extend(p.feed("\": {\"team\": ["));
        all.extend(p.feed("]}}</tool_call>"));
        all.extend(p.flush());
        let pending: Vec<&str> = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ToolCallPending { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(pending, vec!["swarm_spawn"], "got {all:#?}");
    }

    #[test]
    fn no_tool_call_pending_when_no_tool_call() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("plain answer with no tool calls"));
        all.extend(p.flush());
        assert!(!all
            .iter()
            .any(|m| matches!(m, AgentMessage::ToolCallPending { .. })));
    }

    #[test]
    fn only_one_pending_announcement_per_block() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        // Re-feed the same name several times during the same block.
        all.extend(p.feed("<tool_call>{\"name\": \"bash\""));
        all.extend(p.feed(", \"name\": \"ignored\""));
        all.extend(p.feed("}</tool_call>"));
        all.extend(p.flush());
        let pending: Vec<&str> = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ToolCallPending { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(pending.len(), 1, "duplicate announcements: {all:#?}");
        assert_eq!(pending[0], "bash");
    }

    #[test]
    fn each_new_tool_call_announces_independently() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("<tool_call>{\"name\":\"bash\"}</tool_call>"));
        all.extend(p.feed("<tool_call>{\"name\":\"edit\"}</tool_call>"));
        all.extend(p.flush());
        let pending: Vec<&str> = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ToolCallPending { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(pending, vec!["bash", "edit"]);
    }

    /// Native tool-calling turns: tool markup in the stream is prose like any
    /// other — it must not route, drop or cut anything, or the text after a
    /// tag mention disappears (2026-10-21: thinkings cut mid-sentence).
    #[test]
    fn with_prose_tool_calls_off_keeps_the_text_around_a_tag() {
        let mut p = ThinkingParser::with_prose_tool_calls(false);
        let mut all = Vec::new();
        all.extend(p.feed("Antes. <tool_call> y el texto sigue hasta el final"));
        all.extend(p.flush());
        let text: String = all
            .iter()
            .filter_map(|m| match m {
                AgentMessage::ResponseChunk(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Antes. <tool_call> y el texto sigue hasta el final");
    }

    #[test]
    fn with_prose_tool_calls_off_never_announces_a_tool() {
        let mut p = ThinkingParser::with_prose_tool_calls(false);
        let mut all = Vec::new();
        all.extend(p.feed("<tool_call>{\"name\":\"bash\"}</tool_call>"));
        all.extend(p.flush());
        assert!(
            all.iter()
                .all(|m| !matches!(m, AgentMessage::ToolCallPending { .. })),
            "no announcement for prose: {all:#?}"
        );
    }
}
