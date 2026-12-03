//! The `/recap` prompt and the reading of its answer, shared by every surface.
//!
//! A recap is one card that says where the conversation was left. It is built
//! from the text a person sees — never tool output, never host notices — and a
//! side call answers it. The pieces below are the same in the TUI and in the
//! web chat: the prompt, the budget, and the lenient reading of the reply, so
//! the two surfaces cannot disagree about what a recap is built from (spec:
//! `intern/diseno/2026-10-02-recap-al-volver.md`).
//!
//! Nothing here calls a model or touches a store: the surface that owns the
//! session decides which model answers and where the card goes.

use crate::compaction::estimate_tokens;
use crate::session::is_hidden_injected_user_content;
use blazer_common::{ChatMessage, MessageRole};
use chrono::Duration;

/// The `kind` of the card a recap is drawn as.
pub const RECAP_KIND: &str = "recap";
/// A recap of one message is just that message again.
pub const RECAP_MIN_VISIBLE: usize = 2;
/// Room for a reasoning model to think and still answer in ~60 words.
///
/// The answer is ~90 tokens of JSON, and `/no_think` is a request, not a
/// guarantee: at 512 a model that thought first spent the whole cap thinking
/// and the JSON arrived cut mid-word (03-12). The prompt is bounded and the
/// model stops on its own, so a generous cap costs nothing when it is not used.
pub const RECAP_MAX_TOKENS: u32 = 2048;
/// Of the ~8k the side call may use, what the transcript can take (the system
/// prompt and the away line take the rest).
pub const RECAP_TRANSCRIPT_BUDGET: usize = 7500;
/// When the only model available is the ACTIVE one (which may be the dearest
/// the person owns), the transcript shrinks to a few cents' worth.
pub const RECAP_BUDGET_ON_ACTIVE: usize = 2000;

pub const RECAP_SYSTEM: &str = "/no_think\n\
You write a recap card for someone returning to a conversation with a coding \
assistant. You get the visible user/assistant text, oldest first.\n\
Reply with ONLY a JSON object, no prose and no code fences:\n\
{\"summary\": \"...\", \"next_action\": \"...\" or null}\n\
- summary: 40-60 words. The goal, the real progress so far, and any blockers. \
Keep unresolved warnings above minor details.\n\
- next_action: the single most useful next step, or null if there is none.\n\
Write in the same language as the conversation.";

/// What the recap may be built from: the text a person sees in the chat —
/// never tool output, never `System` notices (including earlier recaps).
pub fn recap_visible_messages(messages: &[ChatMessage]) -> Vec<&ChatMessage> {
    messages
        .iter()
        .filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
        .filter(|m| m.kind.as_deref() != Some(RECAP_KIND))
        .filter(|m| {
            let text = m.content.trim();
            !text.is_empty()
                && !is_hidden_injected_user_content(text)
                && !text.starts_with("[emergency compaction:")
                && !text.starts_with("--- compactado")
        })
        .collect()
}

/// "45 minutes", "3 hours 14 minutes", "2 days 3 hours" — English because it
/// goes into the prompt; the model rewrites it in the conversation's language.
pub fn away_duration_label(gap: Duration) -> String {
    fn unit(n: i64, one: &str) -> String {
        format!("{n} {one}{}", if n == 1 { "" } else { "s" })
    }
    let minutes = gap.num_minutes().max(0);
    let (days, hours, mins) = (minutes / 1440, (minutes % 1440) / 60, minutes % 60);
    if days > 0 {
        if hours > 0 {
            format!("{} {}", unit(days, "day"), unit(hours, "hour"))
        } else {
            unit(days, "day")
        }
    } else if hours > 0 {
        if mins > 0 {
            format!("{} {}", unit(hours, "hour"), unit(mins, "minute"))
        } else {
            unit(hours, "hour")
        }
    } else {
        unit(mins, "minute")
    }
}

/// Longest prefix of `text` (on a char boundary) that fits `budget` tokens,
/// closed with an ellipsis. Only used when a single message is over budget.
fn truncate_to_tokens(text: &str, budget: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect();
        if estimate_tokens(&candidate) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

/// The user prompt: an optional away line, then the transcript oldest-first.
/// The budget is filled from the NEWEST message backwards — what happened last
/// matters most, so it is the old end that gets cut.
pub fn recap_prompt(visible: &[&ChatMessage], away: Option<Duration>, budget: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in visible.iter().rev() {
        let who = if matches!(message.role, MessageRole::User) {
            "user"
        } else {
            "assistant"
        };
        let mut line = format!("{who}: {}", message.content.trim());
        let mut cost = estimate_tokens(&line);
        if used + cost > budget {
            if lines.is_empty() {
                line = truncate_to_tokens(&line, budget);
                cost = estimate_tokens(&line);
            } else {
                break;
            }
        }
        used += cost;
        lines.push(line);
    }
    lines.reverse();
    let mut prompt = String::new();
    if let Some(gap) = away {
        prompt.push_str(&format!(
            "The user was away for {} before returning; open the summary by mentioning it.\n\n",
            away_duration_label(gap)
        ));
    }
    prompt.push_str(&lines.join("\n\n"));
    prompt
}

/// Lenient on purpose: models wrap JSON in fences or prose, and a reasoning
/// model opens with a `thinking` block that is not the card. Anything that does
/// not yield a usable `summary` degrades to the reply's own words — a slightly
/// ugly card beats an error for a convenience feature, and a card of tags or
/// braces is not words at all.
pub fn parse_recap_response(raw: &str) -> (String, Option<String>) {
    // Reasoning is not the answer: the recap asked for a JSON object, and a
    // model that thought first put that in front of it (` thinking…`, painted
    // verbatim on 03-12).
    let visible = crate::strip_thinking_blocks(raw);
    let trimmed = visible.trim();
    let parse = |text: &str| -> Option<(String, Option<String>)> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        let summary = value.get("summary")?.as_str()?.trim().to_string();
        if summary.is_empty() {
            return None;
        }
        let next = value
            .get("next_action")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Some((summary, next))
    };
    if let Some(parsed) = parse(trimmed) {
        return parsed;
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if start < end {
            if let Some(parsed) = parse(&trimmed[start..=end]) {
                return parsed;
            }
        }
    }
    // A reply cut before the JSON closed still carries its summary: the output
    // cap landed inside the string, not before it (03-12). Read what is there
    // instead of showing braces and quotes.
    if let Some(summary) = salvage_json_string(trimmed, "summary") {
        return (summary, salvage_json_string(trimmed, "next_action"));
    }
    (trimmed.to_string(), None)
}

/// The string value of `key` in a JSON object that was cut before it closed.
///
/// `text` is what the model wrote, already stripped of its reasoning block:
/// find the key, its colon, and read the quoted value to its closing quote or
/// to the end of what arrived. Escapes are undone for the common cases.
fn salvage_json_string(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let after_key = &text[text.find(&needle)? + needle.len()..];
    let value = after_key.split_once(':')?.1.trim_start();
    let mut chars = value.chars();
    if chars.next()? != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for ch in chars {
        if escaped {
            out.push(match ch {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => break,
            other => out.push(other),
        }
    }
    // A cut that landed on an escape leaves a trailing backslash behind.
    let out = out.trim_end_matches('\\').trim().to_string();
    (!out.is_empty()).then_some(out)
}

/// The reply as a card shows it: the summary, then the next step after an
/// arrow (which needs no translation). An empty reply is an error, not a blank
/// card.
pub fn recap_card(raw: &str) -> Result<String, String> {
    let (summary, next) = parse_recap_response(raw);
    if summary.is_empty() {
        return Err("the model returned an empty recap".to_string());
    }
    Ok(match next {
        Some(next) => format!("{summary}\n\n→ {next}"),
        None => summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn msg(role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: "m".into(),
            role,
            content: content.into(),
            thinking: None,
            tools: vec![],
            attachments: vec![],
            kind: None,
            timestamp: Utc::now(),
        }
    }

    // ---- what the recap is built from -----------------------------------

    #[test]
    fn only_visible_user_and_assistant_text_feeds_the_recap() {
        let mut earlier_recap = msg(MessageRole::System, "tarjeta vieja");
        earlier_recap.kind = Some(RECAP_KIND.into());
        let mut recap_labelled_assistant = msg(MessageRole::Assistant, "otra tarjeta");
        recap_labelled_assistant.kind = Some(RECAP_KIND.into());
        let all = vec![
            msg(MessageRole::User, "arregla el login"),
            msg(MessageRole::System, "Resumen al volver: Llevabas fuera 2h"),
            earlier_recap,
            recap_labelled_assistant,
            msg(MessageRole::Assistant, "   "),
            msg(MessageRole::User, "[Injected] [subagent tiffany] terminé"),
            msg(MessageRole::User, "--- compactado ---"),
            msg(MessageRole::Assistant, "Listo, el login ya valida el token"),
        ];
        let kept: Vec<&str> = recap_visible_messages(&all)
            .iter()
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(
            kept,
            vec!["arregla el login", "Listo, el login ya valida el token"]
        );
    }

    #[test]
    fn a_reminder_the_user_typed_is_still_part_of_the_story() {
        let mut reminder = msg(MessageRole::User, "recuerda usar tabs");
        reminder.kind = Some(crate::session::REMINDER_KIND.into());
        let all = vec![reminder];
        assert_eq!(recap_visible_messages(&all).len(), 1);
    }

    // ---- the prompt ------------------------------------------------------

    #[test]
    fn the_prompt_lists_the_conversation_oldest_first_with_roles() {
        let all = vec![
            msg(MessageRole::User, "hola"),
            msg(MessageRole::Assistant, "dime"),
        ];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert_eq!(prompt, "user: hola\n\nassistant: dime");
    }

    #[test]
    fn the_away_line_goes_first_and_names_the_duration() {
        let all = vec![msg(MessageRole::User, "hola")];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(
            &visible,
            Some(Duration::minutes(194)),
            RECAP_TRANSCRIPT_BUDGET,
        );
        assert!(
            prompt.starts_with("The user was away for 3 hours 14 minutes"),
            "{prompt}"
        );
        assert!(prompt.ends_with("user: hola"));
    }

    #[test]
    fn over_budget_the_old_end_is_cut_and_the_newest_survives() {
        let big = "palabra ".repeat(1500); // ~2k tokens each
        let all: Vec<ChatMessage> = (0..10)
            .map(|i| {
                msg(
                    if i % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    &format!("m{i} {big}"),
                )
            })
            .collect();
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert!(
            estimate_tokens(&prompt) <= RECAP_TRANSCRIPT_BUDGET + 8,
            "too big"
        );
        assert!(prompt.contains("m9 "), "the newest must survive");
        assert!(!prompt.contains("m0 "), "the oldest must be cut");
        // Still chronological after the newest-first fill.
        assert!(prompt.find("m8 ").unwrap() < prompt.find("m9 ").unwrap());
    }

    #[test]
    fn a_single_message_over_budget_is_truncated_not_dropped() {
        let huge = "palabra ".repeat(20_000);
        let all = vec![msg(MessageRole::User, &huge)];
        let visible = recap_visible_messages(&all);
        let prompt = recap_prompt(&visible, None, RECAP_TRANSCRIPT_BUDGET);
        assert!(prompt.starts_with("user: palabra"));
        assert!(prompt.ends_with('…'));
        assert!(estimate_tokens(&prompt) <= RECAP_TRANSCRIPT_BUDGET + 8);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(away_duration_label(Duration::minutes(1)), "1 minute");
        assert_eq!(away_duration_label(Duration::minutes(45)), "45 minutes");
        assert_eq!(away_duration_label(Duration::minutes(120)), "2 hours");
        assert_eq!(
            away_duration_label(Duration::minutes(194)),
            "3 hours 14 minutes"
        );
        assert_eq!(
            away_duration_label(Duration::minutes(3 * 1440 + 180)),
            "3 days 3 hours"
        );
        assert_eq!(away_duration_label(Duration::minutes(1440)), "1 day");
    }

    // ---- reading the reply ----------------------------------------------

    #[test]
    fn a_clean_json_reply_is_read_as_is() {
        let (summary, next) = parse_recap_response(
            r#"{"summary":"Vas por el login.","next_action":"Probar el token"}"#,
        );
        assert_eq!(summary, "Vas por el login.");
        assert_eq!(next.as_deref(), Some("Probar el token"));
    }

    #[test]
    fn fences_and_prose_around_the_json_are_tolerated() {
        let raw =
            "Claro:\n```json\n{\"summary\":\"Resumen\",\"next_action\":null}\n```\nUn saludo.";
        let (summary, next) = parse_recap_response(raw);
        assert_eq!(summary, "Resumen");
        assert_eq!(next, None);
    }

    #[test]
    fn an_empty_or_non_string_next_action_means_no_next_action() {
        let (_, a) = parse_recap_response(r#"{"summary":"x","next_action":"  "}"#);
        let (_, b) = parse_recap_response(r#"{"summary":"x","next_action":3}"#);
        assert_eq!((a, b), (None, None));
    }

    #[test]
    fn unreadable_json_degrades_to_the_raw_text_as_the_summary() {
        let (summary, next) = parse_recap_response("  Estabas con el login y falta el test.  ");
        assert_eq!(summary, "Estabas con el login y falta el test.");
        assert_eq!(next, None);
        // JSON without a usable summary is not "valid" either.
        let (summary, _) = parse_recap_response(r#"{"summary":"","next_action":"x"}"#);
        assert_eq!(summary, r#"{"summary":"","next_action":"x"}"#);
    }

    /// 03-12: the card was painted verbatim as
    /// ` thinkingThe user was away…</think>{"summary": …`. Reasoning is not the
    /// card: it is stripped before anything is read.
    #[test]
    fn reasoning_before_the_json_is_not_part_of_the_card() {
        let raw = " thinkingThe user was away for 8 hours and asked about the login.</think>{\"summary\":\"Vas por el login.\",\"next_action\":\"Probar el token\"}";
        let (summary, next) = parse_recap_response(raw);
        assert_eq!(summary, "Vas por el login.");
        assert_eq!(next.as_deref(), Some("Probar el token"));
        assert!(!summary.contains("think"), "{summary}");
    }

    /// The output cap cut the JSON mid-word (03-12). The value of `summary` is
    /// still there and still readable, so the card shows that instead of a row
    /// of braces.
    #[test]
    fn a_reply_cut_before_the_json_closes_still_yields_its_summary() {
        let raw = r#"{"summary":"El usuario estuvo ausente 8 h y estab"#;
        let (summary, next) = parse_recap_response(raw);
        assert_eq!(summary, "El usuario estuvo ausente 8 h y estab");
        assert_eq!(next, None);
        // The same, behind the reasoning that used up the cap in the first
        // place.
        let raw = format!("{raw}");
        let raw = format!("<think>the user was away</think>{raw}");
        assert_eq!(
            parse_recap_response(&raw).0,
            "El usuario estuvo ausente 8 h y estab"
        );
    }

    /// Text that is not JSON at all keeps its words and loses its tags.
    #[test]
    fn prose_is_the_card_and_its_tags_are_not() {
        let raw = "No pude resumirlo. <think>me lo pienso</think>";
        assert_eq!(parse_recap_response(raw).0, "No pude resumirlo.");
        // An unclosed reasoning tag leaves nothing to show, and nothing to
        // show is an error, not a tag on screen.
        assert!(recap_card("<think>a medias").is_err());
    }

    /// The answer is ~90 tokens of JSON; the cap was 512 in total, so a model
    /// that thought first spent it thinking and the JSON arrived cut. The cap
    /// has to leave room for both.
    #[test]
    fn the_output_cap_leaves_room_for_thinking_and_the_answer() {
        assert!(
            RECAP_MAX_TOKENS >= 1536,
            "the cap ({RECAP_MAX_TOKENS}) is the answer plus the thinking"
        );
    }

    #[test]
    fn the_card_joins_the_next_step_after_an_arrow() {
        assert_eq!(
            recap_card(r#"{"summary":"Vas por el login.","next_action":"Probar el token"}"#),
            Ok("Vas por el login.\n\n→ Probar el token".to_string())
        );
        assert_eq!(recap_card("   "), Err("the model returned an empty recap".to_string()));
    }
}
