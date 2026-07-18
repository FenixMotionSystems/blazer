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
}

impl ThinkingParser {
    pub(super) fn new() -> Self {
        Self {
            pending: String::new(),
            state: ParseState::Normal,
            answer_started: false,
            in_code_fence: false,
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
                    let cp = self.pending.find("<tool_call>");
                    let rp = self.pending.find("<tool_result>");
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
                            let tags: &[&str] = if self.answer_started {
                                &["<tool_call>", "<tool_result>", "```"]
                            } else {
                                &["<think>", "<tool_call>", "<tool_result>", "```"]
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
                        let tc = self.pending.find("<tool_call>");
                        let ta = self.pending.find("<tool_action>");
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
                    if let Some(pos) = self.pending.find("</tool_call>") {
                        // drop tool_call content silently
                        self.pending = self.pending[pos + "</tool_call>".len()..].to_string();
                        self.state = ParseState::Normal;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::AgentMessage;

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
        all.extend(p.feed(
            "Aquí un ejemplo:\n```\n<tool_call>{\"name\":\"bash\"}</tool_call>\n```\nfin",
        ));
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
}
