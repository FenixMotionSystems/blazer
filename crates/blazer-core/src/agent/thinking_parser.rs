use crate::protocol::AgentMessage;

#[derive(PartialEq)]
enum ParseState {
    Normal,
    InThink,
    InToolCall,
}

/// Stateful parser that:
///   • routes <think>…</think>       → ThinkingChunk  (shown in collapsible block)
///   • routes <tool_call>…</tool_call> → dropped       (already processed by agent)
///   • everything else               → ResponseChunk
/// Handles tags split across multiple tokens via a pending buffer.
pub(super) struct ThinkingParser {
    pending: String,
    state: ParseState,
}

impl ThinkingParser {
    pub(super) fn new() -> Self {
        Self {
            pending: String::new(),
            state: ParseState::Normal,
        }
    }

    pub(super) fn feed(&mut self, token: &str) -> Vec<AgentMessage> {
        self.pending.push_str(token);
        let mut out = Vec::new();
        loop {
            match self.state {
                ParseState::Normal => {
                    let tp = self.pending.find("<think>");
                    let cp = self.pending.find("<tool_call>");
                    match (tp, cp) {
                        (None, None) => {
                            let hold =
                                max_suffix_prefix(&self.pending, &["<think>", "<tool_call>"]);
                            let safe = self.pending.len() - hold;
                            if safe > 0 {
                                out.push(AgentMessage::ResponseChunk(
                                    self.pending[..safe].to_string(),
                                ));
                                self.pending = self.pending[safe..].to_string();
                            }
                            break;
                        }
                        _ => {
                            let (pos, tag, next) = match (tp, cp) {
                                (Some(t), Some(c)) if t <= c => (t, "<think>", ParseState::InThink),
                                (Some(t), None) => (t, "<think>", ParseState::InThink),
                                (_, Some(c)) => (c, "<tool_call>", ParseState::InToolCall),
                                _ => unreachable!(),
                            };
                            if pos > 0 {
                                out.push(AgentMessage::ResponseChunk(
                                    self.pending[..pos].to_string(),
                                ));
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

    #[test]
    fn plain_text_passthrough() {
        let mut p = ThinkingParser::new();
        let out = p.feed("hello world");
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], AgentMessage::ResponseChunk(s) if s == "hello world"));
    }

    #[test]
    fn think_block_routes_to_thinking_chunk() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("before <think>reasoning</think> after"));
        all.extend(p.flush());
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ThinkingChunk(s) if s == "reasoning")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "before ")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " after")));
    }

    #[test]
    fn tool_call_is_dropped() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("start <tool_call>{\"name\":\"bash\"}</tool_call> end"));
        all.extend(p.flush());
        assert!(!all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s.contains("<tool_call>"))));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "start ")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " end")));
    }

    #[test]
    fn split_across_tokens() {
        let mut p = ThinkingParser::new();
        let mut all = Vec::new();
        all.extend(p.feed("hel"));
        all.extend(p.feed("lo <think>"));
        all.extend(p.feed("thinking"));
        all.extend(p.feed("</think> end"));
        all.extend(p.flush());
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "hel")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == "lo ")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ThinkingChunk(s) if s == "thinking")));
        assert!(all.iter().any(|m| matches!(m, AgentMessage::ResponseChunk(s) if s == " end")));
    }

    #[test]
    fn suffix_prefix_len_basic() {
        assert_eq!(suffix_prefix_len("hello <think>", "<think>"), 7);
        assert_eq!(suffix_prefix_len("hello", "<think>"), 0);
        assert_eq!(suffix_prefix_len("abc", "abcdef"), 3);
    }
}
