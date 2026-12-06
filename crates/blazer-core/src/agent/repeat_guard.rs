//! Breaking a model out of a loop it cannot see it is in.
//!
//! A model that calls the same tool with the same arguments three times is not
//! making progress, and it will keep going: nothing in its own output tells it
//! that the last result was identical to the one before. Left alone it burns
//! the budget and stops only when a cap trips, which reads to the user as "the
//! search took ten minutes" rather than "it asked the same question nine
//! times".
//!
//! Borrowed from DeepSeek's harness, including the three details that make it
//! work rather than merely exist:
//!
//! - the count is taken **after** execution, so a call that was *refused*
//!   counts too — a model hammering a denied tool is exactly the loop worth
//!   breaking, and it is the loop our own gates create;
//! - arguments are compared with their keys sorted, so `{a,b}` and `{b,a}` are
//!   one call rather than two;
//! - anything the user says resets the streak, because a person stepping in
//!   changes what the next identical call means.
//!
//! It only ever advises. Refusing the call would be the wrong tool here: the
//! repetition is a symptom, and the model is the only party that can choose a
//! different approach.

use super::helpers::strip_named_tag_blocks;

/// Consecutive-identical-call counts at which the model is told, each louder
/// than the last.
const THRESHOLDS: [u32; 3] = [3, 5, 8];

/// How much of the arguments the loud reminder quotes back.
const ARGUMENTS_PREVIEW_CHARS: usize = 500;

/// Identical non-empty lines in a row before a reply counts as degenerate.
///
/// A table or a list has DIFFERENT lines, so nothing legitimate trips it; 40 is
/// well past any list a model writes when it is still making progress, and well
/// under the ~4,000 of the real thing (session 7dd89161, where the model wrote
/// `<tool_call>` and nothing else until the output limit, two minutes later).
pub(super) const DEGENERATE_REPEAT_LINES: usize = 40;

/// How much of the tail this may read to reach [`DEGENERATE_REPEAT_LINES`]
/// lines. The check runs on every streamed token, so it cannot afford to read a
/// whole long answer each time; 64 KB still covers 40 repetitions of any line a
/// model writes in practice.
const DEGENERATE_TAIL_BYTES: usize = 64 * 1024;

/// Whether the reply has degenerated into one line written over and over.
///
/// A model that stops emitting anything but the same line is not slow, it is
/// stuck, and nothing in the stream says so: the tokens keep arriving, the
/// output limit ends it, and the junk is then stored and sent back as if it
/// were the answer (session 7dd89161, where it also reached 492k tokens of
/// context). A legitimate answer repeats a WORD, never a whole line this many
/// times, so the streak is a safe signal.
///
/// Walks backwards from the end of `text` and stops at the first line that
/// differs, so the cost is the tail and not the whole reply. Blank lines are
/// not content: they neither count towards the streak nor break it.
/// Longest repeating line-block the detector will consider.
///
/// Two is the important one: a model that announces one line and then says what
/// it is about to do writes a TWO-line cycle, and those two lines differ from
/// each other, so a detector that only compares a line with the line before it
/// never sees a streak at all. Live case (2026-10-07, DeepSeek-V4-Flash in
/// text mode): fifteen repetitions of
///
/// ```text
/// Voy a leerla.
/// Déjame leer la documentación del nodo TextEncodeQwenImage21.
/// ```
///
/// Thirty lines, pattern 2, 146k of context burned, stopped by hand.
const MAX_CYCLE_LINES: usize = 4;

/// Whole repetitions of a multi-line block before it counts. A cycle of more
/// than one line is much stronger evidence than one line repeated, so it does
/// not need the same volume to be believable — and it cannot use the same bar,
/// because 40 identical lines never arrive when the model is emitting a
/// two-line preamble each time.
const MIN_CYCLE_REPEATS: usize = 3;

/// The least text a repeated block must carry to count. Short labelled lines
/// repeat in perfectly good answers — a form with three "Firma: / Fecha:"
/// pairs (12 characters), field labels, table separators — and three of them
/// are not a model stuck. A narrated loop is longer: "Voy a leerla. / Déjame
/// leer la documentación." is 40, the live one above about 80.
const MIN_CYCLE_BLOCK_CHARS: usize = 24;

/// How much of the tail the clock check reads. Smaller than the line check's
/// 64 KB: a repeated paragraph is a few hundred characters, and this runs on
/// every streamed token.
const CIRCULATING_TAIL_CHARS: usize = 4 * 1024;

/// The least a repeated block must carry to count. A paragraph is the shape
/// this catches (the live one was ~230 characters); a form with three
/// "Firma: / Fecha:" pairs is 40 and is not a loop.
const CIRCULATING_MIN_BLOCK_CHARS: usize = 120;

/// Whole copies of the block, back to back, before it counts. Three: the model
/// that got stuck on 30-11 was on its fifth when the person noticed, and a
/// legitimate answer does not say the same paragraph three times in a row.
const CIRCULATING_MIN_REPEATS: usize = 3;

/// The block that ends the text, when the same one comes back again and again
/// with only its DIGITS changed — counted as `(block chars, copies)`.
///
/// The line check sees nothing here: "…las 3:39…" and "…las 3:40…" are
/// different lines, so no two adjacent lines are ever equal and the streak
/// stays at one. What repeats is the block, and the digits inside it are the
/// model's own churn (30-11, web chat, Inkling at `max` effort: the same
/// paragraph with the clock ticking, ~10k tokens).
///
/// Every digit run folds to one `#`, so a ticking clock (3:39, 3:40) folds to
/// the same text; whitespace is left alone, because that is where copies meet.
///
/// Fenced code is left out of the text this reads (see [`prose_tail`]).
pub(super) fn circulating_block_repetition(text: &str) -> Option<(usize, usize)> {
    let flat = flatten_digits(&prose_tail(text, CIRCULATING_TAIL_CHARS));
    let total = flat.len();
    if total < CIRCULATING_MIN_BLOCK_CHARS * CIRCULATING_MIN_REPEATS {
        return None;
    }
    // Copies of a block are written one after another, so every copy boundary
    // is a line break: those are the only block starts worth trying, newest
    // first. The smallest block that explains the tail is the one to report.
    let mut found: Option<(usize, usize)> = None;
    for (index, character) in flat.iter().enumerate().rev() {
        if *character != '\n' {
            continue;
        }
        let block = total - (index + 1);
        if block < CIRCULATING_MIN_BLOCK_CHARS {
            continue;
        }
        if block * CIRCULATING_MIN_REPEATS > total {
            continue;
        }
        let copies = copies_ending_at(&flat, block);
        if copies >= CIRCULATING_MIN_REPEATS {
            found = Some((block, copies));
        }
    }
    found
}

/// The last `max_chars` characters of `text`, cut at a character boundary.
fn tail_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().rev().nth(max_chars) {
        Some((at, _)) => &text[at..],
        None => text,
    }
}

/// The tail of `text` that is prose, with every fenced code block and every
/// markdown table row left out.
///
/// Code is repetitive on purpose: a table of records whose rows differ only in
/// an id, a match arm per variant, a struct literal per fixture. Digits are
/// folded, so all of those read as the same block written over and over — and
/// it is one, but it is a model writing code, not a model stuck. The check cut
/// a reply in the middle of a table because of it.
///
/// An opening fence with no closing one hides the rest of the text: the check
/// runs on every streamed token, so a half-written table is exactly the moment
/// it used to fire, and the closing marker is still to come.
///
/// The line check ([`is_degenerate_repetition`]) still reads the whole reply, so
/// a model stuck on one line inside a fence is still cut. Only the digit folding
/// is what code shapes defeat, so only it steps around code.
fn prose_tail(text: &str, max_chars: usize) -> String {
    let (start, window) = tail_window(text, max_chars);
    let before = &text[..start];
    let judged = judged_window(window, before);
    // The window can open inside a fence whose marker is thousands of characters
    // above it — a long table has no ``` in its last few KB at all — so the
    // state comes from the text before the window. `contains` first: a long
    // reply with no code in it is the common case and that scan is vectorised.
    let mut inside = fence_open_before(before);
    let mut prose = String::with_capacity(judged.len());
    for line in judged.split_inclusive('\n') {
        if is_fence_line(line) {
            inside = !inside;
            continue;
        }
        // A markdown table row is the same shape as code: one row per record,
        // differing only in numbers. Outside a fence it is still not a loop.
        if !inside && !is_table_row(line) {
            prose.push_str(line);
        }
    }
    prose
}

/// The tail of `text` a check reads, and where it starts.
///
/// Whole lines only: a window that begins mid-line begins with a fragment of
/// one, and a fence marker or a block boundary read in halves is read wrong.
fn tail_window(text: &str, max_chars: usize) -> (usize, &str) {
    let window = tail_chars(text, max_chars);
    let window_start = text.len() - window.len();
    let start = if window_start > 0 && !text[..window_start].ends_with('\n') {
        text[window_start..]
            .find('\n')
            .map_or(text.len(), |at| window_start + at + 1)
    } else {
        window_start
    };
    (start, &text[start..])
}

/// Whether the text before the window leaves a fenced code block open.
fn fence_open_before(before: &str) -> bool {
    before.contains("```") && before.lines().filter(|line| is_fence_line(line)).count() % 2 == 1
}

/// The part of the stream the degeneracy checks are allowed to read.
///
/// `full_response` is what the provider streamed, and it carries two things that
/// are not an answer:
///
/// - **the reasoning**, wrapped in `<think>…</think>` by the providers that
///   report it (see `blazer-common/src/llm.rs`). A model thinking out loud
///   restates the same paragraph while it works something out, and Qwen4 does it
///   in English at length: judging it cut a call before the answer had been
///   written, for being a thought (web chat, 2026-12-06 19:00). The block still
///   open is the ordinary case while streaming — everything after its opening
///   tag is reasoning;
/// - **the calls it wrote**, `<tool_call>…</tool_call>`. Three calls in a row
///   that differ only in a number are three artifacts, not one block over and
///   over — the digit folding is what turns them into a loop.
///
/// A call that never closes is NOT left out: `<tool_call>` and nothing else,
/// thousands of lines, is a model stuck and the reason this guard exists
/// (session 7dd89161).
///
/// The reasoning (and an open call) may have started above the window, so its
/// state comes from the text before it. A fence inside a reasoning block is not
/// counted: reasoning is dropped before fences are looked at.
fn judged_window(window: &str, before: &str) -> String {
    let mut judged = String::with_capacity(window.len() + 12);
    // What was open above the window, restated as a tag of its own, so the same
    // stripper that handles a block starting inside the window handles this one.
    if opens_before(before, "<think", "</think") {
        judged.push_str(" thinking");
    } else if opens_before(before, "<tool_call", "</tool_call")
        || opens_before(before, "<tool_action", "</tool_action>")
    {
        judged.push_str("<tool_call>");
    }
    judged.push_str(window);
    // Longest tag first: `</thinking>` does not close a ` think`, and asking for
    // the shorter one first would truncate the answer that follows it.
    let judged = strip_named_tag_blocks(&judged, "thinking");
    let judged = strip_named_tag_blocks(&judged, "think");
    without_closed_calls(&judged)
}

/// Whether a block opened in `before` has not been closed in it yet — counted,
/// not ordered: a chain of thought outruns a 4 KB window and only the balance
/// says whether one is still open at its end.
fn opens_before(before: &str, open: &str, close: &str) -> bool {
    before.matches(open).count() > before.matches(close).count()
}

/// `text` with every call that closes taken out, and an unclosed one left where
/// it is (see [`judged_window`]).
fn without_closed_calls(text: &str) -> String {
    const CALLS: [(&str, &str); 2] = [
        ("<tool_call", "</tool_call>"),
        ("<tool_action", "</tool_action>"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let next = CALLS
            .iter()
            .filter_map(|(open, close)| rest.find(open).map(|at| (at, *close)))
            .min_by_key(|(at, _)| *at);
        let Some((at, close)) = next else {
            out.push_str(rest);
            return out;
        };
        let Some(close_at) = rest[at..].find(close) else {
            // Never closed: not a call yet, and the flood of an opening tag is
            // exactly what the line check is for. Keep the rest as it is.
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..at]);
        rest = &rest[at + close_at + close.len()..];
    }
}

/// Whether `line` is a markdown fence marker, language tag and all.
///
/// Only the start of a line opens or closes a block: a ``` in the middle of one
/// is an inline span or part of the content, never a boundary. Backticks only —
/// the `~~~` fences markdown also allows do not appear in answers in practice,
/// and missing one leaves the check as it was instead of silencing it.
fn is_fence_line(line: &str) -> bool {
    line.trim_start().starts_with("```")
}

/// Whether `line` is a row of a markdown table (header, rule or record).
fn is_table_row(line: &str) -> bool {
    line.trim_start().starts_with('|')
}

/// The text as characters, with every run of ASCII digits folded into one `#`.
fn flatten_digits(text: &str) -> Vec<char> {
    let mut out = Vec::with_capacity(text.len());
    let mut inside_digits = false;
    for character in text.chars() {
        if character.is_ascii_digit() {
            if !inside_digits {
                out.push('#');
            }
            inside_digits = true;
            continue;
        }
        inside_digits = false;
        out.push(character);
    }
    out
}

/// How many copies of the last `block` characters end `flat`, back to back.
fn copies_ending_at(flat: &[char], block: usize) -> usize {
    let total = flat.len();
    let last = &flat[total - block..];
    let mut copies = 1;
    while (copies + 1) * block <= total {
        let start = total - (copies + 1) * block;
        if &flat[start..start + block] == last {
            copies += 1;
        } else {
            break;
        }
    }
    copies
}

/// Whether the reply has degenerated into one line written over and over, or
/// into a short block of lines written over and over.
///
/// The first case is the original check, unchanged, including the handling of a
/// trailing partial line. The second is a cycle, which the original could not
/// see at all: with a two-line block the lines alternate, so no two adjacent
/// lines are ever equal and the streak stayed at one forever.
pub(super) fn is_degenerate_repetition(text: &str) -> bool {
    let (start, window) = tail_window(text, DEGENERATE_TAIL_BYTES);
    let judged = judged_window(window, &text[..start]);
    one_line_repeated_to_degeneracy(&judged) || block_repeated_to_degeneracy(&judged)
}

fn block_repeated_to_degeneracy(text: &str) -> bool {
    let lines = tail_whole_lines(text, MAX_CYCLE_LINES * (MIN_CYCLE_REPEATS + 1));
    if lines.len() < 2 * MIN_CYCLE_REPEATS {
        return false;
    }
    (2..=MAX_CYCLE_LINES).any(|period| {
        lines.len() >= period * MIN_CYCLE_REPEATS
            && tail_repeats_with_period(&lines, period) >= MIN_CYCLE_REPEATS
    })
}

/// The last `limit` non-empty trimmed lines, oldest first. Only whole lines: a
/// tail cut mid-line is the fragment case and belongs to the single-line check
/// above, which knows how to complete it.
fn tail_whole_lines(text: &str, limit: usize) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    // A trailing fragment is not a line.
    let complete = match text.rfind('\n') {
        Some(at) => &text[..=at],
        None => return Vec::new(),
    };
    let mut budget = DEGENERATE_TAIL_BYTES;
    for line in complete.rsplit('\n') {
        let content = line.trim();
        if !content.is_empty() {
            out.push(content);
            if out.len() >= limit {
                break;
            }
        }
        budget = budget.saturating_sub(line.len() + 1);
        if budget == 0 {
            break;
        }
    }
    out.reverse();
    out
}

/// How many whole times the tail repeats its own last `period` entries,
/// counting back from the newest. A partial block does not count.
fn tail_repeats_with_period(lines: &[&str], period: usize) -> usize {
    if period == 0 || lines.len() < period * 2 {
        return 0;
    }
    let block = &lines[lines.len() - period..];
    // The block has to be primitive — not itself one line repeated. A run of
    // identical lines is also a valid cycle of ANY period (every pair of
    // neighbours matches), and without this the cycle check would claim a run
    // of 39 identical lines, which the single-line check deliberately tolerates
    // until 40. Period 1 keeps its own, much higher, bar for exactly that
    // reason, so the block case must not reach it.
    if block.windows(2).all(|pair| pair[0] == pair[1]) {
        return 0;
    }
    if block.iter().map(|line| line.chars().count()).sum::<usize>() < MIN_CYCLE_BLOCK_CHARS {
        return 0;
    }
    let mut idx = lines.len();
    let mut repeats = 0usize;
    while idx >= period {
        let start = idx - period;
        if &lines[start..idx] != block {
            break;
        }
        repeats += 1;
        idx = start;
    }
    repeats
}

fn one_line_repeated_to_degeneracy(text: &str) -> bool {
    // The line still arriving, which is a fragment: it counts as the line it
    // belongs to only if that line starts with it. Every line before it ended at
    // a newline, so from the second one on they must match exactly.
    let mut fragment: Option<&str> = None;
    let mut whole: Option<&str> = None;
    let mut streak: usize = 0;
    let mut budget = DEGENERATE_TAIL_BYTES;
    let mut rest = text;
    loop {
        let (head, line) = match rest.rsplit_once('\n') {
            Some(split) => split,
            None => ("", rest),
        };
        let content = line.trim();
        if !content.is_empty() {
            if let Some(seen) = whole {
                if seen != content {
                    return false;
                }
            } else if let Some(tail) = fragment {
                if !content.starts_with(tail) {
                    return false;
                }
                whole = Some(content);
            } else {
                fragment = Some(content);
            }
            streak += 1;
            if streak >= DEGENERATE_REPEAT_LINES {
                return true;
            }
        }
        if head.is_empty() {
            return false;
        }
        budget = budget.saturating_sub(line.len() + 1);
        if budget == 0 {
            return false;
        }
        rest = head;
    }
}

/// Identical results from one tool, within a turn, at which the model is told.
const OUTPUT_ADVICE_AT: u32 = 3;
/// …and at which the turn stops, through the same path as a repeated batch.
const OUTPUT_STOP_AT: u32 = 5;

/// How many recent results the repeat is measured over.
///
/// The count used to run over the whole turn and was cleared only when the
/// person spoke or a file changed, so five copies of one answer spread across a
/// hundred calls stopped a turn that was reading, not looping (2026-11-11). A
/// repeat that means something is close together; twelve is well past the five
/// that stops the turn.
const OUTPUT_WINDOW: usize = 12;

/// An output shorter than this says nothing by itself, so the command that
/// produced it becomes part of its identity.
///
/// A shell command has no anchor of its own on purpose: comparing commands
/// would miss the re-run with a cosmetic change, which is the loop worth
/// catching. But a command that prints nothing returns `""`, and one that fails
/// without printing returns `"[exit code 1]\n"` (see `tools/bash.rs`), so five
/// different `rg` runs that found nothing read as one answer five times.
const SHORT_OUTPUT_CHARS: usize = 200;

/// A result the guard has seen, with the tool and target it came from.
struct SeenOutput {
    hash: u64,
    /// What the notice names when this result is the repeated one.
    label: String,
}

#[derive(Default)]
pub(super) struct RepeatGuard {
    /// The call being repeated, as `name` plus key-sorted arguments.
    signature: Option<String>,
    /// How many times in a row it has now been made.
    run: u32,
    /// The last [`OUTPUT_WINDOW`] results, oldest first.
    outputs: std::collections::VecDeque<SeenOutput>,
    /// The most times any one result has come back inside that window.
    worst_output_repeat: u32,
    /// Which tool and target that most-repeated result came from, for the notice.
    worst_output_label: String,
}

/// Tools whose completion changes what a read would return.
const FILE_CHANGING_TOOLS: &[&str] = &["write_file", "edit_file", "move_file", "copy_file"];

/// Arguments that say what a call is about. They are part of a result's
/// identity: the same answer to two different questions is not a repeat.
/// Shell commands have none on purpose (see `observe_output`).
const OUTPUT_ANCHOR_KEYS: &[&str] = &[
    "path",
    "file_path",
    "url",
    "task_id",
    "pattern",
    "query",
    "glob",
    "file_pattern",
];

impl RepeatGuard {
    /// Record a completed call and return the advice the model should see, if
    /// this repetition has reached a threshold.
    pub(super) fn observe(&mut self, name: &str, arguments: &serde_json::Value) -> Option<String> {
        let signature = format!("{name}\u{0}{}", canonical(arguments));
        if self.signature.as_deref() == Some(signature.as_str()) {
            self.run += 1;
        } else {
            self.signature = Some(signature);
            self.run = 1;
        }
        if !THRESHOLDS.contains(&self.run) {
            return None;
        }
        Some(if self.run == THRESHOLDS[0] {
            "[System note: you have now made the same tool call with identical arguments \
             several times in a row. Read the previous result carefully before calling again — \
             if the task is not finished, try a different approach or different arguments \
             rather than repeating the call.]"
                .to_string()
        } else {
            format!(
                "[System note: repeated tool call detected.\n- tool: {name}\n\
                 - consecutive calls: {}\n- arguments: {}\n\
                 These calls are not making progress. Do not call this tool with these exact \
                 arguments again. Read the latest result and choose a different action, \
                 different arguments, or finish with what you already have.]",
                self.run,
                preview(arguments),
            )
        })
    }

    /// Record what a call returned, and say so when the same result keeps
    /// coming back.
    ///
    /// The argument check above only sees exact repeats. A model re-running a
    /// command with a different slice or a reordered list sends new arguments
    /// every time and gets the same answer (2026-10-08, up to fifteen times in
    /// a row). The result is what says it learned nothing new.
    pub(super) fn observe_output(
        &mut self,
        name: &str,
        arguments: &serde_json::Value,
        body: &str,
    ) -> Option<String> {
        // A change to files means the same read may now answer differently, so
        // earlier results no longer count against what comes after.
        if FILE_CHANGING_TOOLS.contains(&name) {
            self.outputs.clear();
            self.worst_output_repeat = 0;
            self.worst_output_label.clear();
            return None;
        }
        if is_polling(arguments) {
            return None;
        }
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        name.hash(&mut hasher);
        // Two different files that happen to read the same are two reads, not
        // one read repeated. A shell command has no such anchor: there the
        // output is the whole identity, which is what catches a re-run with a
        // cosmetic change.
        // Same for waiting on two different background tasks: "Task
        // completed" five times for five builds stopped a turn (2026-10-26).
        // And for searches: five different patterns in one folder that all
        // find nothing are five questions, not one answer (09-11).
        let targets: Vec<&str> = OUTPUT_ANCHOR_KEYS
            .iter()
            .filter_map(|key| arguments.get(*key).and_then(|v| v.as_str()))
            .collect();
        for target in &targets {
            target.hash(&mut hasher);
        }
        // A short result is the exception: "" and "[exit code 1]" are the answer
        // to anything, so the command joins the identity. A long one speaks for
        // itself and the command stays out, which is what catches a re-run with
        // only a cosmetic change (2026-10-08, and 2026-11-11 for the empty
        // answers of five different searches).
        // The whole call, not only bash's `command`: the `git` tool carries its
        // command in `args`, and four silent `git add`s of different files read
        // as one result four times and stopped a turn mid-commit (16-11).
        // Narration (`description`…) stays out, so rewording it does not make
        // a repeat new.
        let short = output_without_footer(name, body).chars().count() < SHORT_OUTPUT_CHARS;
        if short {
            super::doom_loop::effectful_arguments(arguments).hash(&mut hasher);
        }
        // What the file holds now is part of the answer. An image read returns a
        // placeholder that says nothing about the picture, and a file that bash
        // re-renders keeps its path, so the path alone cannot tell two reads apart.
        for key in ["path", "file_path"] {
            if let Some(path) = arguments.get(key).and_then(|v| v.as_str()) {
                file_state(path).hash(&mut hasher);
            }
        }
        for line in body.lines() {
            // A harness footer names a fresh file (and, when truncating, a fresh
            // uuid and count) every call. A tool footer such as the browser's
            // spill pointer or workspace_exec's run paths does the same. Neither
            // is part of the result, so it must not disguise a repeat.
            if !crate::tools::bash::is_harness_footer(line)
                && !is_tool_output_footer(name, line)
            {
                line.trim_end().hash(&mut hasher);
            }
        }
        let hash = hasher.finish();
        // The stop has to say which result came back, and about what: the
        // person sees the notice, not the earlier calls.
        let label = std::iter::once(name.to_string())
            .chain(targets.iter().map(|t| t.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
        self.outputs.push_back(SeenOutput { hash, label });
        while self.outputs.len() > OUTPUT_WINDOW {
            self.outputs.pop_front();
        }
        self.refresh_worst_output();
        let times = self.repeats_of(hash);
        match times {
            OUTPUT_ADVICE_AT => Some(format!(
                "[System note: `{name}` has now returned exactly this result {times} times in \
                 this turn. Running it again, even with slightly different arguments, will not \
                 tell you anything new. Use what you already have, or change approach.]"
            )),
            n if n == OUTPUT_STOP_AT - 1 => Some(format!(
                "[System note: `{name}` returned this same result {n} times. One more identical \
                 result ends the turn. Stop re-checking: act on it, or finish.]"
            )),
            _ => None,
        }
    }

    /// How many of the last [`OUTPUT_WINDOW`] results are `hash`.
    fn repeats_of(&self, hash: u64) -> u32 {
        self.outputs.iter().filter(|seen| seen.hash == hash).count() as u32
    }

    /// Which result has come back most often inside the window, and where from.
    /// Recalculated as the window slides, so an old repeat falls out of it
    /// instead of counting for the rest of the turn.
    fn refresh_worst_output(&mut self) {
        let mut worst = 0;
        let mut label = String::new();
        for seen in &self.outputs {
            let times = self.repeats_of(seen.hash);
            if times > worst {
                worst = times;
                label = seen.label.clone();
            }
        }
        self.worst_output_repeat = worst;
        self.worst_output_label = label;
    }

    /// Whether one result has come back often enough to stop the turn.
    pub(super) fn output_loop(&self) -> bool {
        self.worst_output_repeat >= OUTPUT_STOP_AT
    }

    /// `output_loop`, and if so start counting again, so a person who lets
    /// the agent go on is not stopped again by the very next call. Returns the
    /// tool and target whose result repeated, which is what the stop names.
    pub(super) fn take_output_loop(&mut self) -> Option<String> {
        if !self.output_loop() {
            return None;
        }
        self.outputs.clear();
        self.worst_output_repeat = 0;
        Some(std::mem::take(&mut self.worst_output_label))
    }

    /// A person said something, so the streak no longer means what it meant.
    pub(super) fn user_spoke(&mut self) {
        self.signature = None;
        self.run = 0;
        self.outputs.clear();
        self.worst_output_repeat = 0;
        self.worst_output_label.clear();
    }
}

/// Files up to this size are fingerprinted by their bytes; larger ones by size
/// and modification time, so the check never reads a whole video on every call.
const CONTENT_HASH_LIMIT: u64 = 8 * 1024 * 1024;

/// What the file at `path` holds right now, as a fingerprint: its size plus a
/// hash of its bytes (or of its modification time when it is large). `None` when
/// the path is not a regular file, such as a directory being searched.
fn file_state(path: &str) -> Option<(u64, u64)> {
    use std::hash::{Hash, Hasher};
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    if len <= CONTENT_HASH_LIMIT {
        std::fs::read(path).ok()?.hash(&mut hasher);
    } else {
        meta.modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos()
            .hash(&mut hasher);
    }
    Some((len, hasher.finish()))
}

/// Lines a tool appends or emits that name a fresh file or timestamp on every
/// call and are not part of its answer. One function per tool, each shared
/// with the code that writes the line, so the writer and the comparison
/// cannot drift apart.
fn is_tool_output_footer(name: &str, line: &str) -> bool {
    match name {
        "screenshot" => crate::tools::computer_use::is_output_footer(line),
        "workspace_exec" => crate::tools::workspace::is_output_footer(line),
        name if name.starts_with("browser_") => crate::tools::browser::is_output_footer(line),
        _ => false,
    }
}

/// The output without the lines the harness adds rather than the command
/// printing: the spill and truncation footers, and the exit code `bash`
/// prepends.
fn output_without_footer(name: &str, body: &str) -> String {
    body.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !crate::tools::bash::is_harness_footer(line)
                && !is_tool_output_footer(name, line)
                && !(trimmed.starts_with("[exit code ") && trimmed.trim_end().ends_with(']'))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Waiting on something prints the same thing until it changes; that is not a
/// loop. Recognised by the shell idioms for waiting.
fn is_polling(arguments: &serde_json::Value) -> bool {
    let Some(command) = arguments.get("command").and_then(|c| c.as_str()) else {
        return false;
    };
    [
        "sleep ", "watch ", "tail -f", "--follow", "until ", "while ",
    ]
    .iter()
    .any(|idiom| command.contains(idiom))
}

/// Arguments as a string that does not depend on key order.
fn canonical(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let body: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{key}:{}", canonical(&map[key])))
                .collect();
            format!("{{{}}}", body.join(","))
        }
        serde_json::Value::Array(items) => {
            let body: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", body.join(","))
        }
        other => other.to_string(),
    }
}

fn preview(value: &serde_json::Value) -> String {
    let rendered = canonical(value);
    match rendered.char_indices().nth(ARGUMENTS_PREVIEW_CHARS) {
        Some((at, _)) => format!("{}…", &rendered[..at]),
        None => rendered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Found reviewing the cycle check (2026-10-08): a form with three
    /// short labelled pairs read as a model stuck in a loop.
    #[test]
    fn a_short_labelled_block_repeated_is_a_form_not_a_loop() {
        let form = "Firma:\nFecha:\n\n".repeat(3) + "\n";
        assert!(!is_degenerate_repetition(&form), "{form}");
        let live = "Voy a leerla.\nDéjame leer la documentación del nodo TextEncodeQwenImage21.\n"
            .repeat(3);
        assert!(
            is_degenerate_repetition(&live),
            "the real cycle must still be caught"
        );
    }

    /// 30-11, 14:17, the web chat. Asked for a long story, Inkling wrote the
    /// same block over and over — and the only thing that changed between
    /// copies was the clock: "3:39", "3:40", "3:41". No line was ever equal to
    /// the one before, so the line check below never fired, and ten thousand
    /// tokens went out before anyone stopped it.
    ///
    /// The block is what repeats: the digits inside it are the model's own
    /// churn, not content.
    #[test]
    fn the_same_block_with_a_clock_ticking_is_a_loop() {
        let block = "La habitación seguía igual. El reloj de la pared marcaba las 3:39 y la \
                     lluvia no paraba de golpear la ventana. Marta contó las baldosas otra vez, \
                     una por una, y llegó al mismo número de siempre: cuarenta y dos.";
        assert!(block.chars().count() > 120, "a paragraph-sized block");
        // The same paragraph six times, the clock ticking once per copy.
        let mut text = String::new();
        for minute in 39..45 {
            text.push_str(&block.replace("3:39", &format!("3:{minute}")));
            text.push_str("\n\n");
        }
        assert!(
            circulating_block_repetition(&text).is_some(),
            "the clock loop must be caught: {text}"
        );
    }

    /// The half that keeps the check honest: a poem with a chorus repeats a
    /// block on purpose, and verses between choruses are what tells it apart.
    /// A guard that stops this is worse than the loop it prevents.
    #[test]
    fn a_poem_with_a_chorus_is_not_a_loop() {
        let poem = [
            "La tarde cae despacio sobre el tejado, y el aire huele a tierra recién mojada.",
            "Quien canta, dice el refrán, espanta su mal cantando; quien calla lo guarda entero.",
            "Una farola se enciende en la esquina y dibuja en el suelo una mancha amarilla.",
            "Quien canta, dice el refrán, espanta su mal cantando; quien calla lo guarda entero.",
            "El gato del portal cruza la calle sin mirar, como quien ya sabe dónde va.",
            "Quien canta, dice el refrán, espanta su mal cantando; quien calla lo guarda entero.",
            "Mañana será otro día, dice la vecina, y cierra la ventana con cuidado.",
        ]
        .join("\n\n");
        assert!(
            circulating_block_repetition(&poem).is_none(),
            "a chorus between verses is not a loop: {poem}"
        );
        assert!(!is_degenerate_repetition(&poem), "and the line check agrees");
        // Two copies in a row are still a poem, not a loop yet.
        let twice = [poem.clone(), poem.clone()].join("\n\n");
        assert!(circulating_block_repetition(&twice).is_none());
    }

    /// A form whose labels repeat is short: the block check must not count it.
    #[test]
    fn a_short_form_repeated_is_not_a_loop_whatever_the_numbers() {
        let form = "Firma: 1\nFecha: 2026-11-30\n\n".repeat(4);
        assert!(circulating_block_repetition(&form).is_none(), "{form}");
    }

    /// A table of records lives in a fence, and every row of it changes only in
    /// a number: the guard folds digits, so a dozen rows of one table read as
    /// one block written over and over. It did — the check cut the reply in the
    /// middle of the table. Writing code is allowed to repeat its shape.
    #[test]
    fn a_table_of_records_inside_a_code_fence_is_not_a_loop() {
        let fenced = format!("```rust\n{}```\n", register_rows(12));
        assert!(fenced.chars().count() > CIRCULATING_MIN_BLOCK_CHARS * CIRCULATING_MIN_REPEATS);
        assert!(
            circulating_block_repetition(&fenced).is_none(),
            "code is meant to repeat its shape:\n{fenced}"
        );
    }

    /// The same table with no fence: a markdown table in the chat, which is how
    /// Inkling answers "lístame…" most of the time. Its rows differ only in
    /// numbers too, so the digit folding read them as one block written over
    /// and over and cut the answer in the middle of the table (30-11 review of
    /// the code-fence fix: the false positive was still there outside fences).
    #[test]
    fn a_markdown_table_in_prose_is_not_a_loop() {
        // Mid-stream: the check runs on every token, so the moment that counts
        // is the table half written, before any closing sentence.
        let table = format!("Estos son los registros:\n\n{}", register_rows(12));
        assert!(table.chars().count() > CIRCULATING_MIN_BLOCK_CHARS * CIRCULATING_MIN_REPEATS);
        assert!(
            circulating_block_repetition(&table).is_none(),
            "a table repeats its shape on purpose:\n{table}"
        );
    }

    /// The reasoning is not the reply. Qwen4 thinks in English and out loud, and
    /// a model working through a problem restates the same paragraph while it
    /// gets somewhere — here with the clock of the paragraph ticking, which is
    /// exactly the shape the digit folding reads as a loop. The provider writes
    /// that reasoning into the same token stream, wrapped in ` thinking`, so the
    /// check was cutting the CALL for something the model had not yet said, and
    /// discarding an answer it had not written (web chat, 2026-12-06 19:00).
    #[test]
    fn reasoning_still_arriving_is_not_a_loop() {
        let text = thinking_loop(41..=45);
        assert!(
            circulating_block_repetition(&text).is_none(),
            "an open reasoning block hides what is inside it:\n{text}"
        );
        assert!(!is_degenerate_repetition(&text));
    }

    /// And closed reasoning does not hide a loop in the ANSWER: the answer is
    /// still the answer, however the model arrived at it.
    #[test]
    fn a_loop_in_the_answer_is_still_a_loop_after_closed_reasoning() {
        let mut text = thinking_loop(41..=45);
        text.push_str("</think");
        text.push('>');
        text.push_str("\n\n");
        let paragraph = "La habitación seguía igual, el reloj de la pared marcaba las 3:39 y la \
                         lluvia no paraba de golpear la ventana; Marta contó las baldosas otra vez.";
        for minute in 39..45 {
            text.push_str(&paragraph.replace("3:39", &format!("3:{minute}")));
            text.push_str("\n\n");
        }
        assert!(
            circulating_block_repetition(&text).is_some(),
            "the reasoning is skipped, not the reply:\n{text}"
        );
    }

    /// A call is not prose either. Three calls in a row that differ only in a
    /// number are three artifacts, not a loop — and the digit folding made them
    /// one block written over and over, so the check cut a call that was making
    /// progress (the web chat of 2026-12-06 asked for a ZIP opening and a PDF
    /// read, one call per artifact).
    #[test]
    fn three_tool_calls_that_differ_only_in_a_number_are_not_a_loop() {
        let mut text = String::from("Voy a mirar los tres.\n\n");
        for index in 1..=3 {
            text.push_str(&tool_call(
                &format!("unzip -l paquete-{index}.zip && pdftotext -layout informe-{index}.pdf -"),
            ));
            text.push('\n');
        }
        assert!(
            circulating_block_repetition(&text).is_none(),
            "one call per artifact is progress:\n{text}"
        );
        assert!(!is_degenerate_repetition(&text));
    }

    /// And the same call three times is the repeat guard's business, not this
    /// one's: the guard advises, the model chooses another route. Cutting the
    /// call throws away everything the turn had done.
    #[test]
    fn the_same_tool_call_three_times_is_the_repeat_guards_business() {
        let call = tool_call("unzip -l paquete.zip && pdftotext -layout informe.pdf -");
        let text = [call.clone(), call.clone(), call].join("\n") + "\n";
        assert!(circulating_block_repetition(&text).is_none(), "{text}");
        assert!(!is_degenerate_repetition(&text));
    }

    /// The half that keeps it honest: a reply that opens a call and never
    /// closes it is not a call, it is the model stuck. Session 7dd89161 wrote
    /// `<tool_call>` and nothing else until the output limit; that is still
    /// degeneracy, and it is still cut.
    #[test]
    fn an_unclosed_tool_call_written_over_and_over_is_still_a_loop() {
        let text = (0..DEGENERATE_REPEAT_LINES)
            .map(|_| "<tool_call>\n")
            .collect::<String>();
        assert!(is_degenerate_repetition(&text), "{text}");
    }

    /// Streaming: the model has opened a fence and the closing marker has not
    /// arrived yet. Everything after an opening marker is code until it closes,
    /// so a half-written table must not cut the call.
    #[test]
    fn an_unclosed_fence_at_the_end_hides_the_rows_in_it() {
        let text = format!(
            "Los registros que salieron:\n\n```csv\n{}",
            register_rows(12)
        );
        assert!(
            circulating_block_repetition(&text).is_none(),
            "an open fence hides what follows it:\n{text}"
        );
    }

    /// The window is the last few KB and a table can be longer than that, so
    /// the opening marker may sit well above it. The fence state has to come
    /// from the text before the window, or the rows below it read as prose.
    #[test]
    fn a_fence_whose_marker_is_above_the_window_still_hides_its_rows() {
        let rows = register_rows(200);
        assert!(
            rows.chars().count() > CIRCULATING_TAIL_CHARS,
            "the table has to outrun the window for this to test anything"
        );
        // Still streaming, so the fence has no closing marker yet: without
        // reading the parity from above the window there is no ``` in it at all.
        let text = format!("```csv\n{rows}");
        assert!(
            circulating_block_repetition(&text).is_none(),
            "the marker above the window still opens the fence"
        );
    }

    /// The half that keeps the fence handling honest: prose after a closed
    /// fence is prose again, and the clock loop the check exists for is caught.
    #[test]
    fn the_clock_loop_after_a_closed_fence_is_still_a_loop() {
        let paragraph = "La habitación seguía igual, el reloj de la pared marcaba las 3:39 y la \
                         lluvia no paraba de golpear la ventana; Marta contó las baldosas otra vez.";
        assert!(paragraph.chars().count() > CIRCULATING_MIN_BLOCK_CHARS);
        let mut text = String::from("```rust\nlet misma = \"habitación\";\n```\n\n");
        for minute in 39..45 {
            text.push_str(&paragraph.replace("3:39", &format!("3:{minute}")));
            text.push_str("\n\n");
        }
        assert!(
            circulating_block_repetition(&text).is_some(),
            "a closed fence does not hide the prose after it:\n{text}"
        );
    }

    /// And code at the end does not hide a loop that happened before it: the
    /// fence is skipped, not the reply.
    #[test]
    fn a_closed_fence_at_the_end_does_not_hide_the_loop_before_it() {
        let paragraph = "La habitación seguía igual, el reloj de la pared marcaba las 3:39 y la \
                         lluvia no paraba de golpear la ventana; Marta contó las baldosas otra vez.";
        let mut text = String::new();
        for minute in 39..45 {
            text.push_str(&paragraph.replace("3:39", &format!("3:{minute}")));
            text.push_str("\n\n");
        }
        text.push_str("```text\n42\n```\n");
        assert!(
            circulating_block_repetition(&text).is_some(),
            "trailing code must not swallow the loop above it:\n{text}"
        );
    }

    /// One model thinking out loud: the same paragraph again and again, its
    /// clock ticking once per copy. Qwen4 reasons in English and restates
    /// itself while it gets somewhere (web chat, 2026-12-06 19:00).
    fn thinking_loop(minutes: std::ops::RangeInclusive<u32>) -> String {
        let block = "Let me look at the archive again. The listing shows the same folder at \
                     {clock}, the PDF is inside it and the manifest has not been read yet; I \
                     should check the manifest before running anything else.";
        let mut text = String::from("<think");
        text.push('>');
        for minute in minutes {
            text.push_str(&block.replace("{clock}", &format!("10:{minute}")));
            text.push_str("\n\n");
        }
        text
    }

    /// A text-mode tool call, as a model writes it into the answer.
    fn tool_call(command: &str) -> String {
        format!(
            "<tool_call>{{\"name\":\"workspace_exec\",\"arguments\":{{\"command\":\"{command}\"}}}}</tool_call>"
        )
    }

    /// `n` rows of one records table — the shape a model writes to report a
    /// listing, where every column that changes is a number.
    fn register_rows(n: usize) -> String {
        let mut rows = String::from("| id | nodo | estado | creado |\n|---|---|---|---|\n");
        for id in 0..n {
            rows.push_str(&format!("| {id} | nodo-{id} | listo | 2026-11-{id} |\n"));
        }
        rows
    }

    fn python_slice(n: usize) -> serde_json::Value {
        json!({"command": format!("python3 -c \"print(open('/tmp/w.json').read()[:{n}])\"")})
    }

    /// 2026-10-08: MiMo ran the same `python3 -c` five to fifteen times,
    /// changing only the slice (`[:200]`, `[:170]`, `[:160]`) — different
    /// arguments every time, so nothing caught it — and got the same output.
    #[test]
    fn the_same_output_again_and_again_is_a_loop_whatever_the_arguments() {
        let mut guard = RepeatGuard::default();
        // The live answer was a long node table; only the slice changed. It has
        // to stay above SHORT_OUTPUT_CHARS, or the command joins the identity
        // (2026-11-11) and the repeat it is here to catch disappears.
        let body = (0..12)
            .map(|i| format!("{i} Nodo{i} {{ inputs: latent, model, positive, negative }}"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = body.as_str();
        assert!(guard
            .observe_output("bash", &python_slice(200), body)
            .is_none());
        assert!(guard
            .observe_output("bash", &python_slice(170), body)
            .is_none());
        let advice = guard
            .observe_output("bash", &python_slice(160), body)
            .expect("the third identical output earns a word");
        assert!(advice.contains("bash"), "{advice}");
        assert!(!guard.output_loop(), "advice first, not a stop");
        guard.observe_output("bash", &python_slice(150), body);
        guard.observe_output("bash", &python_slice(140), body);
        assert!(
            guard.output_loop(),
            "five identical outputs in one turn stop it"
        );
        assert!(guard.take_output_loop().is_some());
        assert!(!guard.output_loop(), "taken: the next stop needs five more");
    }

    /// 09-11, item 9: the stop names the result that repeated and the target it
    /// came from. A bare "read_file" sends the person looking through calls
    /// they cannot see from the notice.
    #[test]
    fn the_loop_names_the_result_that_repeated_and_its_target() {
        let mut guard = RepeatGuard::default();
        for _ in 0..5 {
            guard.observe_output("read_file", &json!({"path": "src/a.rs"}), "same");
        }
        assert_eq!(
            guard.take_output_loop().as_deref(),
            Some("read_file src/a.rs")
        );
        assert!(guard.take_output_loop().is_none(), "taken, nothing to name");
    }

    /// The log line names a fresh file every call; it says nothing about the
    /// result and must not disguise a repeat.
    #[test]
    fn the_log_footer_does_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        // Above SHORT_OUTPUT_CHARS, so the command stays out of the identity
        // and only the footer can be what makes the results look different.
        let result = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        for i in 0..5 {
            let body = format!("{result}\n[Log: /home/u/.blazer/tmp/{i}.log (1 total lines). Use Bash with read_after to filter.]");
            guard.observe_output("bash", &python_slice(i), &body);
        }
        assert!(guard.output_loop());
    }

    /// `read_after` replaces the log footer with `[Full log: <path>]`, and that
    /// path also names a fresh file every call. The same long result must still
    /// read as the same result.
    #[test]
    fn the_full_log_footer_does_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        let result = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        for i in 0..5 {
            let body = format!("{result}\n[Full log: /tmp/full-{i}.log]");
            guard.observe_output("bash", &python_slice(i), &body);
        }
        assert!(guard.output_loop());
    }

    /// Over 200 lines, `truncate_if_long` appends a footer naming a fresh uuid
    /// and the line count. Both change every call, so the footer as a whole has
    /// to be ignored, not just its path.
    #[test]
    fn the_truncated_output_footer_does_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        let result = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        for i in 0..5 {
            let body = format!(
                "{result}\n\n[Output truncated: 240 lines total. \
                 Full output saved to /home/u/.blazer/tmp/{i}.txt — \
                 use ReadFile with offset/limit to navigate.]"
            );
            guard.observe_output("bash", &python_slice(i), &body);
        }
        assert!(guard.output_loop());
    }

    /// The browser's spill footer names a fresh `.txt` per call. The preview
    /// above it is the answer; the pointer is not.
    #[test]
    fn the_browser_spill_footer_does_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        let result = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        for i in 0..5 {
            let body = format!(
                "{result}\n\n[Output truncated to 4000 of 900000 chars. \
                 FULL output saved to /home/u/.blazer/tmp/blazer-browser-content-{i}.txt — \
                 read a window with read_file (offset/limit), or for a very large file \
                 hand the path to a sub_agent (type=explore) to grep/extract just what \
                 you need instead of reading it all yourself.]"
            );
            guard.observe_output("browser_content", &json!({}), &body);
        }
        assert!(guard.output_loop());
    }

    /// `screenshot` answers only with the path of a uuid-named PNG. Two
    /// screenshots of the same screen are the same result.
    #[test]
    fn the_screenshot_path_does_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let body =
                format!("path: /home/u/.blazer/tmp/screenshot-0000000{i}-1111-2222-3333-444444444444.png");
            guard.observe_output("screenshot", &json!({}), &body);
        }
        assert!(guard.output_loop());
    }

    /// `workspace_exec` returns pretty JSON whose start stamp, elapsed time and
    /// log paths name a fresh date and uuid every run. The command's answer is
    /// the rest of the record.
    #[test]
    fn the_workspace_exec_run_paths_do_not_make_an_output_new() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let body = serde_json::to_string_pretty(&json!({
                "status": "ok",
                "sandboxMode": "process_workspace",
                "profile": "general",
                "command": "ls -la",
                "cwd": "/workspaces/sess/repo",
                "relativeCwd": ".",
                "workspaceRoot": "/workspaces/sess",
                "repoDir": "/workspaces/sess/repo",
                "attachmentsDir": "/workspaces/sess/attachments",
                "artifactsDir": "/workspaces/sess/artifacts",
                "scratchDir": "/workspaces/sess/scratch",
                "logsDir": "/workspaces/sess/logs",
                "startedAt": format!("2026-11-11T10:00:{i:02}Z"),
                "durationMs": 100 + i,
                "exitCode": 0,
                "stdoutPath": format!("20261111T100000Z-0000000{i}-1111-2222-3333-444444444444.stdout.log"),
                "stderrPath": format!("20261111T100000Z-0000000{i}-1111-2222-3333-444444444444.stderr.log"),
                "recordPath": format!("20261111T100000Z-0000000{i}-1111-2222-3333-444444444444.json"),
                "stdoutPreview": "total 0\ndrwxr-xr-x 2 u u 40 Nov 11 10:00 .\n",
                "stderrPreview": "",
                "notes": ["Use scratch for intermediate files."]
            }))
            .unwrap();
            guard.observe_output("workspace_exec", &json!({"command": "ls -la"}), &body);
        }
        assert!(guard.output_loop());
    }

    /// The other half: ignoring the footer must not make every long output look
    /// alike. Five different results stay five different results.
    #[test]
    fn a_genuinely_different_long_output_is_not_a_loop() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let result = (0..12)
                .map(|j| format!("| nodo-{i}-{j} | listo |"))
                .collect::<Vec<_>>()
                .join("\n");
            let body = format!("{result}\n[Full log: /tmp/full-{i}.log]");
            guard.observe_output("bash", &python_slice(i), &body);
        }
        assert!(
            !guard.output_loop(),
            "different long results are not one result repeated"
        );
    }

    /// 2026-11-11: five different `rg` runs that find nothing return the same
    /// "[exit code 1]" and nothing else. Only the output was compared, so they
    /// counted as one answer back five times and stopped a turn that was
    /// reading, not looping. A short output says nothing by itself.
    #[test]
    fn different_failing_commands_with_the_same_empty_error_are_not_one_result() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let command = json!({"command": format!("rg -n 'nada-{i}' crates/")});
            guard.observe_output("bash", &command, "[exit code 1]\n");
        }
        assert!(
            !guard.output_loop(),
            "five different searches that found nothing are five questions"
        );
    }

    /// Same shape with a command that succeeds silently.
    #[test]
    fn different_silent_commands_are_not_one_answer() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let command = json!({"command": format!("mkdir -p /tmp/scratch/{i}")});
            guard.observe_output("bash", &command, "");
        }
        assert!(
            !guard.output_loop(),
            "five different silent commands are five questions"
        );
    }

    /// 16-11, `arreglo-i18n` in Fenix Deck: `git add` of different files, each
    /// followed by its commit, prints nothing. The `git` tool carries its
    /// command in `args`, not `command`, so four silent adds read as one result
    /// four times and the turn stopped before its last commit.
    #[test]
    fn different_silent_git_calls_are_not_one_answer() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let call = json!({"args": ["add", format!("src/f{i}.rs")], "cwd": ".", "subcommand": "add"});
            guard.observe_output("git", &call, "");
        }
        assert!(
            !guard.output_loop(),
            "five adds of five files are five different calls"
        );
    }

    /// Narration still does not make a silent call new.
    #[test]
    fn a_silent_call_with_only_its_description_changed_is_still_a_loop() {
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let call = json!({"command": "git status --short", "description": format!("vuelta {i}")});
            guard.observe_output("bash", &call, "");
        }
        assert!(guard.output_loop());
    }

    /// The other half of it: one command run again and again is still a loop,
    /// even when it prints nothing at all.
    #[test]
    fn the_same_silent_command_five_times_is_still_a_loop() {
        let mut guard = RepeatGuard::default();
        let command = json!({"command": "git status --short"});
        for _ in 0..5 {
            guard.observe_output("bash", &command, "");
        }
        assert!(guard.output_loop());
    }

    /// 2026-10-08, the case this guard was built for: the command changes (the
    /// slice does) but the answer is the same long table. A long output does
    /// say something by itself, so the command stays out of its identity.
    #[test]
    fn different_commands_with_the_same_long_output_are_still_one_result() {
        let body = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(body.chars().count() > 200, "the fixture must be long");
        let mut guard = RepeatGuard::default();
        for i in 0..5 {
            let command = json!({"command": format!("sed -n '{i}p' /tmp/w.json")});
            guard.observe_output("bash", &command, &body);
        }
        assert!(
            guard.output_loop(),
            "the same long answer to five questions is one answer repeated"
        );
    }

    /// The count used to run over the whole turn, so five copies of one result
    /// spread across a hundred calls stopped it. It is measured over the recent
    /// window now: a dozen unrelated results in between wash the repeat out.
    #[test]
    fn the_same_long_output_twelve_results_apart_is_not_a_loop() {
        let body = (0..12)
            .map(|i| format!("| nodo-{i} | listo |"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut guard = RepeatGuard::default();
        for round in 0..5 {
            let command = json!({"command": format!("cat /tmp/w.json # {round}")});
            guard.observe_output("bash", &command, &body);
            for i in 0..12 {
                guard.observe_output(
                    "read_file",
                    &json!({"path": format!("/tmp/otro-{round}-{i}.txt")}),
                    &format!("distinto {round} {i}"),
                );
            }
        }
        assert!(
            !guard.output_loop(),
            "the same answer a dozen unrelated results apart is not a loop"
        );
    }

    /// Waiting on something legitimately prints the same thing until it
    /// changes: a sleep-and-check is not a loop.
    #[test]
    fn polling_is_not_a_loop() {
        let mut guard = RepeatGuard::default();
        let poll = json!({"command": "sleep 30; docker ps --filter name=comfy"});
        for _ in 0..6 {
            assert!(guard
                .observe_output("bash", &poll, "comfy  Up 2 minutes")
                .is_none());
        }
        assert!(!guard.output_loop());
    }

    #[test]
    fn different_files_with_the_same_text_are_different_reads() {
        let mut guard = RepeatGuard::default();
        for i in 0..6 {
            guard.observe_output(
                "read_file",
                &json!({"path": format!("/tmp/f{i}.txt")}),
                "same",
            );
        }
        assert!(!guard.output_loop());
    }

    /// 09-11, item 9: five searches for five different things, in the same
    /// folder, all answered "No matches found". Only the folder was compared,
    /// so they counted as one result coming back five times and stopped the
    /// turn. The pattern is what the search is for; it is part of its identity.
    #[test]
    fn different_searches_with_the_same_empty_answer_are_not_one_result() {
        let mut guard = RepeatGuard::default();
        for pattern in ["fn a", "fn b", "struct c", "enum d", "impl e"] {
            guard.observe_output(
                "grep",
                &json!({"pattern": pattern, "path": "crates"}),
                "No matches found",
            );
        }
        assert!(
            !guard.output_loop(),
            "five different questions with no answer are not one answer repeated"
        );
    }

    /// 09-11, item 9: the count ran over the whole autonomous turn, so reading
    /// an unchanged file again after unrelated edits counted as the same result
    /// coming back. An edit is a change in what the reads would answer, so it
    /// starts the count again. The same reads with no change in between are
    /// still a loop.
    #[test]
    fn an_edit_makes_earlier_reads_of_unchanged_files_new_again() {
        let read = json!({"path": "src/unchanged.rs"});
        let mut guard = RepeatGuard::default();
        for _ in 0..4 {
            guard.observe_output("read_file", &read, "same");
        }
        guard.observe_output("edit_file", &json!({"path": "src/other.rs"}), "ok");
        for _ in 0..4 {
            guard.observe_output("read_file", &read, "same");
        }
        assert!(
            !guard.output_loop(),
            "eight reads with an edit in the middle are not eight repeats of one answer"
        );

        let mut without_edit = RepeatGuard::default();
        for _ in 0..8 {
            without_edit.observe_output("read_file", &read, "same");
        }
        assert!(without_edit.output_loop());
    }

    /// Live case (09-11): an image read returns a placeholder text that does not
    /// depend on the bytes ("[Image file, 143 KB: attached below ...]"), while
    /// the attached picture changes every time the file is re-rendered by bash.
    /// Same path plus same placeholder counted as the same result, five times
    /// over. The file's content is part of what the read returned.
    #[test]
    fn re_rendered_image_with_the_same_placeholder_is_not_one_result() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("fix-icono.png");
        let placeholder = "[Image file, 8 B: attached below so you can see it] path: fix-icono.png";
        let mut guard = RepeatGuard::default();
        for render in [b"render-1", b"render-2", b"render-3", b"render-4", b"render-5"] {
            // Same length on purpose: only the content differs.
            std::fs::write(&png, render).unwrap();
            guard.observe_output(
                "read_file",
                &json!({"path": png.display().to_string()}),
                placeholder,
            );
        }
        assert!(
            !guard.output_loop(),
            "five different pictures behind one placeholder are five different reads"
        );
    }

    /// The same bytes read again are still a repeat: the content check must not
    /// make the detector blind to a real loop.
    #[test]
    fn an_unchanged_file_read_five_times_is_still_a_loop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("same.txt");
        std::fs::write(&file, "same bytes").unwrap();
        let mut guard = RepeatGuard::default();
        for _ in 0..5 {
            guard.observe_output(
                "read_file",
                &json!({"path": file.display().to_string()}),
                "same bytes",
            );
        }
        assert!(guard.output_loop());
    }

    #[test]
    fn a_person_stepping_in_resets_the_output_count() {
        let mut guard = RepeatGuard::default();
        for _ in 0..4 {
            guard.observe_output("read_file", &json!({"path": "a"}), "same");
        }
        guard.user_spoke();
        guard.observe_output("read_file", &json!({"path": "a"}), "same");
        assert!(!guard.output_loop());
    }

    #[test]
    fn a_call_made_once_is_not_a_loop() {
        let mut guard = RepeatGuard::default();
        assert!(guard
            .observe("web_search", &json!({"query": "a"}))
            .is_none());
        assert!(guard
            .observe("web_search", &json!({"query": "b"}))
            .is_none());
    }

    #[test]
    fn the_third_identical_call_earns_a_word() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "molex mega-fit"});
        assert!(guard.observe("web_search", &args).is_none());
        assert!(guard.observe("web_search", &args).is_none());
        let advice = guard.observe("web_search", &args).expect("three is a loop");
        assert!(advice.contains("different approach"), "{advice}");
    }

    #[test]
    fn the_fifth_names_the_tool_and_the_arguments() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "molex mega-fit"});
        let mut last = None;
        for _ in 0..5 {
            last = guard.observe("web_search", &args);
        }
        let advice = last.expect("five is a louder loop");
        assert!(advice.contains("web_search"), "{advice}");
        assert!(advice.contains("molex mega-fit"), "{advice}");
        assert!(advice.contains("consecutive calls: 5"), "{advice}");
    }

    #[test]
    fn key_order_does_not_disguise_the_same_call() {
        let mut guard = RepeatGuard::default();
        guard.observe("web_search", &json!({"query": "x", "max_results": 5}));
        guard.observe("web_search", &json!({"max_results": 5, "query": "x"}));
        let advice = guard.observe("web_search", &json!({"query": "x", "max_results": 5}));
        assert!(advice.is_some(), "reordered keys are the same call");
    }

    #[test]
    fn a_person_stepping_in_resets_the_streak() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "x"});
        guard.observe("read_file", &args);
        guard.observe("read_file", &args);
        guard.user_spoke();
        assert!(
            guard.observe("read_file", &args).is_none(),
            "after the user speaks, the next call starts a new streak"
        );
    }

    #[test]
    fn a_different_tool_breaks_the_streak() {
        let mut guard = RepeatGuard::default();
        let args = json!({"query": "x"});
        guard.observe("web_search", &args);
        guard.observe("web_search", &args);
        guard.observe("web_fetch", &args);
        assert!(guard.observe("web_search", &args).is_none());
    }

    // =====================================================================
    // is_degenerate_repetition — the same loop, one layer up
    //
    // Session 7dd89161: the model wrote `<tool_call>` and nothing else,
    // ~4,000 lines, until the 8,192-token output limit stopped it two
    // minutes later. The junk was then stored as the answer and sent back.
    // =====================================================================

    fn repeated_line(lines: usize) -> String {
        (0..lines)
            .map(|_| "<tool_call>")
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_same_line_forty_times_is_degenerate() {
        assert!(is_degenerate_repetition(&repeated_line(
            DEGENERATE_REPEAT_LINES
        )));
        // The line in flight counts too: the cut cannot wait for a newline
        // that a stuck model may never write.
        let partial = format!("{}\n<too", repeated_line(DEGENERATE_REPEAT_LINES - 1));
        assert!(is_degenerate_repetition(&partial), "{partial}");
    }

    #[test]
    fn one_line_short_of_the_streak_is_not_degenerate() {
        assert!(!is_degenerate_repetition(&repeated_line(
            DEGENERATE_REPEAT_LINES - 1
        )));
    }

    /// The false positive that matters: a table or a list is many lines, and
    /// they are all different. Cutting one of those would end a real answer
    /// halfway.
    #[test]
    fn a_list_or_a_table_is_not_degenerate() {
        let table = (0..200)
            .map(|row| format!("| fila {row} | valor |"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!is_degenerate_repetition(&table));
        let list = (0..200)
            .map(|item| format!("- {item}. paso del plan"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!is_degenerate_repetition(&list));
    }

    #[test]
    fn a_prose_answer_is_not_degenerate() {
        assert!(!is_degenerate_repetition(
            "Buenos dias, como puedo ayudarte?"
        ));
        assert!(!is_degenerate_repetition(""));
    }

    /// Blank lines are not content: they must not count towards the streak, and
    /// a model that pads its loop with them must still be caught.
    #[test]
    fn blank_lines_neither_count_nor_break_the_streak() {
        let padded = (0..DEGENERATE_REPEAT_LINES)
            .map(|_| "<tool_call>\n\n")
            .collect::<String>();
        assert!(is_degenerate_repetition(&padded), "{padded}");
        // One line short, however much whitespace sits between them.
        let almost = (0..DEGENERATE_REPEAT_LINES - 1)
            .map(|_| "<tool_call>\n\n")
            .collect::<String>();
        assert!(!is_degenerate_repetition(&almost));
    }

    /// Trailing spaces come out of how a stream is chunked, not out of meaning:
    /// they must not disguise the streak.
    /// The live case, 2026-10-07: DeepSeek-V4-Flash in text mode repeated a
    /// TWO-line block fifteen times. Thirty lines, 146k of context, and the
    /// machine never bogged down — the stream just kept arriving, so only a
    /// person stopped it. No two adjacent lines are equal, so the original
    /// single-line streak stayed at one and saw nothing.
    #[test]
    fn a_two_line_block_repeated_over_and_over_is_degenerate() {
        let text = repeats(
            "Voy a leerla.\nDéjame leer la documentación del nodo TextEncodeQwenImage21.",
            6,
        );
        assert!(
            is_degenerate_repetition(&text),
            "six repetitions of a two-line block is stuck, not progress"
        );
    }

    /// Three is the bar for a multi-line block, because a cycle is far stronger
    /// evidence than a repeated line. One or two is a model thinking out loud.
    #[test]
    fn one_or_two_repetitions_of_a_block_is_not_degenerate() {
        let block = "Voy a leerla.\nDéjame leer la documentación.";
        assert!(!is_degenerate_repetition(&repeats(block, 1)));
        assert!(!is_degenerate_repetition(&repeats(block, 2)));
        assert!(is_degenerate_repetition(&repeats(block, 3)));
    }

    /// A block that ends mid-repeat is still stuck; the check must not need a
    /// whole number of copies to be there.
    #[test]
    fn a_block_repetition_cut_short_still_counts() {
        let text = format!(
            "{}Voy a leerla.",
            repeats("Voy a leerla.\nDéjame leer la documentación.", 4)
        );
        assert!(is_degenerate_repetition(&text));
    }

    /// The dangerous false positive: a run of identical lines is ALSO a
    /// two-line cycle, so the cycle check has to leave it to the single-line
    /// check and its much higher bar. Thirty-nine is not degenerate.
    #[test]
    fn a_plain_run_of_identical_lines_is_still_only_judged_at_forty() {
        let line = "sigo pensando en el mismo nodo";
        assert!(!is_degenerate_repetition(&format!("{line}\n").repeat(39)));
        assert!(is_degenerate_repetition(&format!("{line}\n").repeat(40)));
    }

    /// Prose that happens to repeat a line is not a cycle of a BLOCK, and a
    /// table has different rows, so neither may trip it.
    #[test]
    fn a_table_of_forty_rows_is_not_a_cycle() {
        let mut table = String::new();
        for i in 0..40 {
            table.push_str(&format!("| nodo-{i} | listo |\n"));
        }
        assert!(!is_degenerate_repetition(&table));
    }

    /// A real answer: forty lines, all similar in shape, none of them cycling.
    /// A check that only asked "does this line match one higher up" would call
    /// this degenerate.
    #[test]
    fn a_long_ordinary_answer_is_not_a_cycle() {
        let mut answer = String::new();
        for i in 0..40 {
            answer.push_str(&format!(
                "El nodo {i} arranca sin intervencion de red y escribe en cola local.\n"
            ));
        }
        assert!(!is_degenerate_repetition(&answer));
    }

    /// `n` copies of `block`, one per line, newline-terminated. `str::repeat`
    /// would concatenate without a break and weld the last line of one copy to
    /// the first of the next, which is not what a repeating reply looks like.
    fn repeats(block: &str, n: usize) -> String {
        (0..n).map(|_| block).collect::<Vec<_>>().join("\n") + "\n"
    }

    #[test]
    fn waiting_on_different_tasks_is_not_one_result_repeated() {
        let mut guard = RepeatGuard::default();
        for i in 0..6 {
            guard.observe_output(
                "wait_task",
                &json!({"task_id": format!("task-{i}"), "timeout_ms": 600000}),
                "Task completed. Status: {\"completed\":0}",
            );
        }
        assert!(
            !guard.output_loop(),
            "five builds that each finished are not a loop"
        );
    }

    #[test]
    fn trailing_spaces_do_not_disguise_the_streak() {
        let padded = (0..DEGENERATE_REPEAT_LINES)
            .map(|_| "<tool_call>  ")
            .collect::<Vec<_>>()
            .join("\n");
        assert!(is_degenerate_repetition(&padded), "{padded}");
    }
}
