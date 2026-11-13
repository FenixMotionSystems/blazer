//! One hard ceiling for a single tool result, whatever tool produced it.
//!
//! Every tool cuts its own output finely (bash at 50 KiB and 200 lines, grep
//! and glob through the same cut, `read_task_output` at the tail), but nothing
//! covered the results that take another path into the history: an MCP server,
//! a subagent's report, a tool of the server, the text of an error, a session
//! loaded from before the per-tool cuts existed. On 2026-11-13 one `bash` result
//! put 107 MB into the history: 16.2 M tokens in a 1 M window, an emergency
//! compaction that could not help (the giant was among the messages it keeps),
//! an HTTP 413 and a session nobody could use again.
//!
//! This is the net under all of them, applied twice: when a result enters the
//! history (`Agent::record_tool_outcome`) and again when the request is built,
//! so a session that already carries a giant can still be used.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use super::bash::{blazer_tmp_path, cap_output_bytes_with};

/// Most bytes one tool result may carry into the model's history.
///
/// Deliberately high: this is a safety net, not the fine cut each tool already
/// does for itself. The largest legitimate results measured here are a whole
/// `skill_read` body (32.4 KB) and a `bash` result after its own 50 KiB cap;
/// 256 KiB is several times either and still only ~64 k tokens — a sixteenth of
/// a 1 M window — so one bad result can no longer eat a session.
pub const MAX_RESULT_BYTES: usize = 256 * 1024;

/// Room left under [`MAX_RESULT_BYTES`] for the notes a cut adds (what was
/// omitted, where the whole text went), so a cut result is itself under the
/// ceiling and cutting it again changes nothing. Without it the result was cut
/// once when it was produced and a second time, a few hundred bytes over, when
/// it entered the history — with a second spill of the already-cut text.
const NOTE_ROOM: usize = 2 * 1024;

/// Most bytes one message may carry in a request.
///
/// Higher than [`MAX_RESULT_BYTES`] on purpose: in text mode one message holds
/// every result of a turn (`[Tool: a] … [Tool: b] …`), each already under the
/// ceiling, and cutting that block at 256 KiB would silently drop whole
/// legitimate results from the middle. The request only needs a bound that
/// keeps one message from breaking the body, like the 107 MB of 2026-11-13.
pub const MAX_REQUEST_MESSAGE_BYTES: usize = 4 * MAX_RESULT_BYTES;

/// Cut `text` to [`MAX_RESULT_BYTES`], keeping its start and its end.
///
/// `spilled_to` is where the whole text went, when it went anywhere: the note
/// then says so, because a cut result the model cannot follow up is a result it
/// will re-run. Callers that are building a request say nothing instead of
/// re-spilling the same bytes on every call — the text is still on disk in the
/// session file the history was read from.
pub fn cut_result<'a>(text: &'a str, spilled_to: Option<&Path>) -> Cow<'a, str> {
    cut_to(text, MAX_RESULT_BYTES, spilled_to)
}

fn cut_to<'a>(text: &'a str, max_bytes: usize, spilled_to: Option<&Path>) -> Cow<'a, str> {
    if text.len() <= max_bytes {
        return Cow::Borrowed(text);
    }
    let view = cap_output_bytes_with(text, max_bytes - NOTE_ROOM);
    match spilled_to {
        Some(path) => Cow::Owned(format!(
            "{view}\n[Full result saved to {} — read it with ReadFile and offset/limit, or filter it with Bash and read_after.]",
            path.display()
        )),
        None => view,
    }
}

/// Cut a tool result on its way into the history, spilling the whole text to
/// `~/.blazer/tmp/` first so the model can still read what was cut.
///
/// Never fails: if the spill cannot be written the result is cut anyway, and
/// the session file keeps the original either way.
pub async fn cap_for_history(text: &str) -> String {
    if text.len() <= MAX_RESULT_BYTES {
        return text.to_string();
    }
    let spilled = spill(text).await;
    cut_result(text, spilled.as_deref()).into_owned()
}

/// The heaviest message of a history, and the tool it came from when its text
/// says so.
///
/// The 413 notice has to name what weighs. Until 2026-11-13 it only talked
/// about images — `maxRequestImageBytes`, "read fewer screenshots" — while the
/// request that broke carried no image at all: it carried 107 MB of tool
/// output, and the advice pointed at nothing the person could act on.
pub struct Heaviest<'a> {
    /// "user", "assistant" or "tool".
    pub role: &'a str,
    /// The tool whose result this is, from the `[Tool: name]` header
    /// `record_tool_outcome` writes.
    pub tool: Option<&'a str>,
    pub bytes: usize,
}

/// The heaviest message in `messages`, if there is one.
pub fn heaviest_message<'a>(
    messages: &'a [blazer_common::llm::ChatMessage],
) -> Option<Heaviest<'a>> {
    let heaviest = messages
        .iter()
        .max_by_key(|message| message.content.len())?;
    Some(Heaviest {
        role: &heaviest.role,
        tool: tool_name_in(&heaviest.content),
        bytes: heaviest.content.len(),
    })
}

/// Total bytes of text the messages carry.
pub fn history_bytes(messages: &[blazer_common::llm::ChatMessage]) -> usize {
    messages.iter().map(|message| message.content.len()).sum()
}

fn tool_name_in(content: &str) -> Option<&str> {
    let rest = content.split_once("[Tool: ")?.1;
    let end = rest.find(']')?;
    let name = rest[..end].trim();
    (!name.is_empty()).then_some(name)
}

/// Cut every message over the limit, in place.
///
/// For building the request: a session that already carries a result from
/// before this ceiling existed (or one imported from elsewhere) has to keep
/// working, and the request is the only thing that has to fit. The history in
/// memory and on disk is left exactly as it is — the cut here is a view.
///
/// Cuts at [`MAX_RESULT_BYTES`]: for the emergency rung, where the history has
/// to fit whatever it costs. A request uses [`cut_request_messages`].
pub fn cut_messages(messages: &mut [blazer_common::llm::ChatMessage]) {
    cut_messages_to(messages, MAX_RESULT_BYTES);
}

/// [`cut_messages`] at [`MAX_REQUEST_MESSAGE_BYTES`], for building a request.
pub fn cut_request_messages(messages: &mut [blazer_common::llm::ChatMessage]) {
    cut_messages_to(messages, MAX_REQUEST_MESSAGE_BYTES);
}

fn cut_messages_to(messages: &mut [blazer_common::llm::ChatMessage], max_bytes: usize) {
    for message in messages.iter_mut() {
        if message.content.len() > max_bytes {
            message.content = cut_to(&message.content, max_bytes, None).into_owned();
        }
    }
}

async fn spill(text: &str) -> Option<PathBuf> {
    let path = blazer_tmp_path().ok()?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.ok()?;
    }
    tokio::fs::write(&path, text).await.ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_result_is_handed_over_untouched() {
        let text = "hola\n".repeat(100);
        assert_eq!(cut_result(&text, None), text);
    }

    #[test]
    fn a_giant_result_is_cut_to_the_limit_and_keeps_both_ends() {
        let text = format!("PRINCIPIO{}FINAL", "x".repeat(5 * 1024 * 1024));
        let cut = cut_result(&text, None);
        assert!(
            cut.len() <= MAX_RESULT_BYTES + 512,
            "cut to {} bytes, over the limit",
            cut.len()
        );
        assert!(cut.starts_with("PRINCIPIO"));
        assert!(cut.ends_with("FINAL"));
    }

    #[test]
    fn the_rest_of_a_giant_result_says_where_it_went() {
        let text = format!("PRINCIPIO{}FINAL", "x".repeat(5 * 1024 * 1024));
        let path = Path::new("/home/user/.blazer/tmp/abc.txt");
        let cut = cut_result(&text, Some(path));
        assert!(cut.contains("/home/user/.blazer/tmp/abc.txt"));
        assert!(
            cut.contains("5"),
            "the size that was dropped is in the note"
        );
    }

    #[tokio::test]
    async fn a_giant_tool_result_enters_the_history_cut_and_on_disk() {
        let text = format!("PRINCIPIO{}FINAL", "y".repeat(5 * 1024 * 1024));
        let kept = cap_for_history(&text).await;
        assert!(kept.len() <= MAX_RESULT_BYTES + 1024);
        let path = kept
            .rsplit("saved to ")
            .next()
            .and_then(|rest| rest.split(" — ").next())
            .expect("the cut result names the spilled file");
        let saved = std::fs::read_to_string(path.trim()).expect("the spill exists");
        assert_eq!(saved.len(), text.len());
        let _ = tokio::fs::remove_file(path.trim()).await;
    }

    /// A result is cut where it is produced and passes the ceiling again on
    /// its way into the history: the second pass must find nothing to do, or
    /// the model gets a cut of a cut and a second spill of the cut text.
    #[test]
    fn a_cut_result_is_under_the_ceiling_and_is_not_cut_again() {
        let text = format!("PRINCIPIO{}FINAL", "x".repeat(5 * 1024 * 1024));
        let path = Path::new("/home/user/.blazer/tmp/abc.txt");
        let once = cut_result(&text, Some(path)).into_owned();
        assert!(once.len() <= MAX_RESULT_BYTES, "{} bytes", once.len());
        let framed = format!("[Tool: bash]\n{once}\n\n");
        assert!(framed.len() <= MAX_RESULT_BYTES);
        assert!(matches!(cut_result(&once, None), Cow::Borrowed(_)));
    }

    /// In text mode one message carries every result of a turn. Five
    /// legitimate results of 100 KB each must reach the model whole.
    #[test]
    fn a_text_mode_block_of_several_results_travels_whole() {
        use blazer_common::llm::ChatMessage;
        let block: String = (0..5)
            .map(|i| format!("[Tool: read_file]\nfichero {i}\n{}\n\n", "z".repeat(100_000)))
            .collect();
        let mut history = vec![ChatMessage::text("user", block.clone())];
        cut_request_messages(&mut history);
        assert_eq!(history[0].content, block);
    }

    #[tokio::test]
    async fn a_small_result_does_not_touch_the_disk() {
        let kept = cap_for_history("corto").await;
        assert_eq!(kept, "corto");
    }

    #[test]
    fn a_request_built_from_a_giant_history_fits() {
        use blazer_common::llm::ChatMessage;
        // The session of 2026-11-13: 18 messages, one tool result of 5 MB
        // among the recent ones.
        let mut history: Vec<ChatMessage> = (0..18)
            .map(|i| ChatMessage::text("user", format!("mensaje {i}")))
            .collect();
        history[15] = ChatMessage::tool_result(
            "call_1",
            format!("[Tool: bash]\n{}\n\n", "x".repeat(5 * 1024 * 1024)),
        );
        cut_request_messages(&mut history);
        let total: usize = history.iter().map(|m| m.content.len()).sum();
        assert!(
            total < MAX_REQUEST_MESSAGE_BYTES + 64 * 1024,
            "the request body is {total} bytes with a 1 MiB ceiling per message"
        );
        assert_eq!(history.len(), 18, "no message is dropped");
        assert_eq!(history[15].tool_call_id.as_deref(), Some("call_1"));
        assert!(history[15].content.starts_with("[Tool: bash]"));
    }
}
