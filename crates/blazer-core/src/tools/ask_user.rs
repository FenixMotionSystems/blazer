use anyhow::Context;
use serde_json::Value;

use blazer_common::ask::{
    AskAnswer, AskPreviewKind, AskQuestion, MAX_ASK_OPTIONS, MAX_ASK_QUESTIONS,
};

const FREEFORM_ONLY_SENTINEL: &str = "none";

#[derive(Clone, Debug)]
pub struct AskUserRequest {
    pub question: String,
    pub options: Vec<String>,
    pub allow_freeform: bool,
    /// The questions the call asked, in the multi-question form. Empty while
    /// only the legacy single-question shape has been parsed.
    pub questions: Vec<AskQuestion>,
}

pub fn parse_ask_user_request(args: &Value) -> anyhow::Result<AskUserRequest> {
    // The multi-question form (decision 10.3): `questions` holds 1 to 4 of
    // them and everything else travels inside each one. It is the only shape
    // that carries option descriptions, previews and multi-answer questions;
    // the legacy `question` + `options` strings keep working untouched.
    if args.get("questions").is_some() {
        if args
            .get("question")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .is_some_and(|value| !value.is_empty())
        {
            anyhow::bail!(
                "ask_user takes either 'question' (one question) or 'questions' (1 to 4), not both"
            );
        }
        let questions = parse_question_list(args.get("questions").unwrap())?;
        return Ok(AskUserRequest {
            question: String::new(),
            options: Vec::new(),
            allow_freeform: true,
            questions,
        });
    }

    let question = args
        .get("question")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .context("ask_user requires a non-empty 'question'")?
        .to_string();

    let raw_options = args
        .get("options")
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let _explicit_allow_freeform = args
        .get("allow_freeform")
        .and_then(|value| value.as_bool())
        .unwrap_or(true);

    let options = normalize_options(raw_options);
    // The host always provides a typed answer path, even if older callers
    // still send allow_freeform=false.
    let allow_freeform = true;

    Ok(AskUserRequest {
        question,
        options,
        allow_freeform,
        questions: Vec::new(),
    })
}

/// The `questions` array of the multi-question form: 1 to `MAX_ASK_QUESTIONS`
/// entries, each with a short header, its own options (2 to 4, with optional
/// description and preview) and whether it takes several answers.
fn parse_question_list(list: &Value) -> anyhow::Result<Vec<AskQuestion>> {
    let entries = list
        .as_array()
        .context("ask_user 'questions' must be an array of 1 to 4 questions")?;
    if entries.is_empty() {
        anyhow::bail!("ask_user 'questions' must hold at least one question");
    }
    if entries.len() > MAX_ASK_QUESTIONS {
        anyhow::bail!(
            "ask_user asks at most {MAX_ASK_QUESTIONS} questions in one call, not {}",
            entries.len()
        );
    }
    entries.iter().map(parse_rich_question).collect()
}

fn parse_rich_question(value: &Value) -> anyhow::Result<AskQuestion> {
    let header = value
        .get("header")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .context("each question needs a short non-empty 'header'")?
        .to_string();

    let question = value
        .get("question")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .context("each question needs a non-empty 'question'")?
        .to_string();

    let multiple = value
        .get("multiple")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);

    let raw_options = value
        .get("options")
        .and_then(|value| value.as_array())
        .context("each question needs an 'options' array")?;
    if !(2..=MAX_ASK_OPTIONS).contains(&raw_options.len()) {
        anyhow::bail!(
            "each question offers 2 to {MAX_ASK_OPTIONS} options, not {}",
            raw_options.len()
        );
    }
    let mut options = Vec::with_capacity(raw_options.len());
    for raw in raw_options {
        options.push(parse_rich_option(raw)?);
    }

    if multiple && options.iter().any(|option| option.preview.is_some()) {
        anyhow::bail!("a preview is only for a single-answer question (multiple: false)");
    }

    Ok(AskQuestion {
        header,
        question,
        options,
        multiple,
    })
}

fn parse_rich_option(value: &Value) -> anyhow::Result<blazer_common::ask::AskOption> {
    let label = value
        .get("label")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .context("each option needs a non-empty 'label'")?
        .to_string();

    let description = value
        .get("description")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let preview = value
        .get("preview")
        .filter(|value| !value.is_null())
        .map(parse_preview)
        .transpose()?;

    Ok(blazer_common::ask::AskOption {
        label,
        description,
        preview,
    })
}

fn parse_preview(value: &Value) -> anyhow::Result<blazer_common::ask::AskPreview> {
    let kind = value
        .get("type")
        .and_then(|value| value.as_str())
        .and_then(|kind| match kind.trim() {
            "text" => Some(AskPreviewKind::Text),
            "html" => Some(AskPreviewKind::Html),
            _ => None,
        })
        .context("a preview's 'type' must be \"text\" or \"html\"")?;

    let content = value
        .get("content")
        .and_then(|value| value.as_str())
        .context("a preview needs its drawing in 'content'")?
        .to_string();
    if content.trim().is_empty() {
        anyhow::bail!("a preview's 'content' cannot be empty");
    }
    if content.chars().count() > blazer_common::ask::MAX_PREVIEW_CHARS {
        anyhow::bail!(
            "a preview is capped at {} characters",
            blazer_common::ask::MAX_PREVIEW_CHARS
        );
    }

    Ok(blazer_common::ask::AskPreview { kind, content })
}

fn normalize_options(options: Vec<String>) -> Vec<String> {
    if options.len() == 1
        && options[0]
            .trim()
            .eq_ignore_ascii_case(FREEFORM_ONLY_SENTINEL)
    {
        Vec::new()
    } else {
        options
    }
}

pub fn normalize_ask_user_response(
    request: &AskUserRequest,
    raw_response: &str,
) -> anyhow::Result<(String, Option<usize>)> {
    let trimmed = raw_response.trim();
    if trimmed.is_empty() {
        anyhow::bail!("ask_user requires a non-empty response");
    }

    if let Ok(index) = trimmed.parse::<usize>() {
        if (1..=request.options.len()).contains(&index) {
            return Ok((request.options[index - 1].clone(), Some(index - 1)));
        }
    }

    if let Some(index) = request.options.iter().position(|option| option == trimmed) {
        return Ok((trimmed.to_string(), Some(index)));
    }

    if request.allow_freeform {
        Ok((trimmed.to_string(), None))
    } else {
        anyhow::bail!("ask_user requires choosing one of the provided options")
    }
}

pub fn render_ask_user_response(
    request: &AskUserRequest,
    answer: &str,
    selected_option: Option<usize>,
) -> String {
    let mut output = String::new();
    output.push_str("Question: ");
    output.push_str(request.question.trim());
    output.push('\n');
    output.push_str("Answer: ");
    output.push_str(answer.trim());
    output.push('\n');

    if let Some(index) = selected_option {
        output.push_str("Selected option: ");
        output.push_str(&(index + 1).to_string());
        output.push('\n');
    }

    output
}

/// The inverse of [`render_ask_user_response`]: the answer (and the option it
/// picked, zero-based) out of what a finished `ask_user` call recorded. `None`
/// when `output` is not in that shape — a failure, or a record from before the
/// format settled — so the caller shows it as it is.
///
/// This lives beside the writer so the two cannot drift apart: a transcript
/// that is rebuilt from a session file has nothing but this text to go on.
pub fn parse_ask_user_answer(question: &str, output: &str) -> Option<(String, Option<usize>)> {
    let rest = output
        .strip_prefix("Question: ")?
        .strip_prefix(question.trim())?
        .strip_prefix("\nAnswer: ")?;
    let rest = rest.strip_suffix('\n').unwrap_or(rest);
    let (answer, selected) = match rest.rsplit_once('\n') {
        Some((answer, last)) => match last
            .strip_prefix("Selected option: ")
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
        {
            Some(index) => (answer, Some(index)),
            None => (rest, None),
        },
        None => (rest, None),
    };
    Some((answer.to_string(), selected))
}

/// The host's answers to a multi-question call, one per question, checked
/// against the options they name. A question the person left unanswered keeps
/// an empty text; the render says so explicitly.
pub fn normalize_ask_answers(
    request: &AskUserRequest,
    answers: &[AskAnswer],
) -> Vec<AskAnswer> {
    let mut normalized = vec![
        AskAnswer {
            question: 0,
            selected: Vec::new(),
            text: String::new(),
        };
        request.questions.len()
    ];
    for answer in answers {
        let Some(index) = request.questions.get(answer.question) else {
            continue;
        };
        let entry = &mut normalized[answer.question];
        let mut selected: Vec<usize> = answer
            .selected
            .iter()
            .copied()
            .filter(|option| *option < index.options.len())
            .collect();
        selected.sort_unstable();
        selected.dedup();
        let text = if answer.text.trim().is_empty() {
            // A bare selection carries no text: the labels are the answer.
            selected
                .iter()
                .map(|option| index.options[*option].label.clone())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            answer.text.trim().to_string()
        };
        entry.selected = selected;
        entry.text = text;
    }
    normalized
}

/// What a question with no answer from the person says, in the record the
/// model reads: explicit, so a skipped question is not mistaken for an empty
/// yes.
pub const UNANSWERED: &str = "(sin respuesta)";

/// The tool result of a multi-question call: every question with its answer,
/// in one block the model reads at once.
pub fn render_ask_user_answers(request: &AskUserRequest, answers: &[AskAnswer]) -> String {
    let mut output = String::new();
    for (index, question) in request.questions.iter().enumerate() {
        let answer = answers.get(index);
        let number = index + 1;
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&format!("Question {number}: {}\n", question.question.trim()));
        let text = answer
            .map(|answer| answer.text.trim())
            .filter(|text| !text.is_empty())
            .unwrap_or(UNANSWERED);
        output.push_str(&format!("Answer {number}: {text}\n"));
        if let Some(selected) = answer.map(|answer| answer.selected.as_slice()) {
            if !selected.is_empty() {
                let picked = selected
                    .iter()
                    .map(|option| (option + 1).to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                output.push_str(&format!("Selected options {number}: {picked}\n"));
            }
        }
    }
    output
}

/// The inverse of [`render_ask_user_answers`]: the questions and their answers
/// out of what a finished multi-question call recorded. `None` when the output
/// is not that shape — a failure, a legacy single-question record, or text
/// from before the format settled.
pub fn parse_ask_user_answers(output: &str) -> Option<Vec<AskAnswerRecord>> {
    let lines: Vec<&str> = output.lines().collect();
    let mut records = Vec::new();
    let mut line = 0;
    let mut number = 1;
    while line < lines.len() {
        let question_prefix = format!("Question {number}: ");
        let question = lines.get(line)?.strip_prefix(&question_prefix)?.to_string();
        line += 1;

        let answer_prefix = format!("Answer {number}: ");
        let first = lines.get(line)?.strip_prefix(&answer_prefix)?.to_string();
        line += 1;
        let mut body = vec![first];
        let mut selected = Vec::new();
        let selected_prefix = format!("Selected options {number}: ");
        // The answer runs until the line that closes it — the selected list —
        // or the next question, so a typed answer may span several lines.
        while let Some(&text) = lines.get(line) {
            if let Some(picked) = text.strip_prefix(&selected_prefix) {
                selected = picked
                    .split(',')
                    .filter_map(|n| n.trim().parse::<usize>().ok())
                    .filter_map(|n| n.checked_sub(1))
                    .collect();
                line += 1;
                continue;
            }
            let next = format!("Question {}: ", number + 1);
            if text.starts_with(&next) || text.starts_with("Question 1: ") {
                break;
            }
            body.push(text.to_string());
            line += 1;
        }
        while body.last().is_some_and(|last| last.trim().is_empty()) {
            body.pop();
        }
        let answer = body.join("\n");

        records.push(AskAnswerRecord {
            question,
            answer,
            selected,
        });
        number += 1;
    }
    (!records.is_empty()).then_some(records)
}

/// One question and its answer, as a finished multi-question call recorded
/// them: what a transcript rebuilt from a session file reads back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskAnswerRecord {
    pub question: String,
    pub answer: String,
    /// The chosen options, zero-based. Empty for a typed answer.
    pub selected: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use blazer_common::ask::{AskAnswer, AskPreview, AskPreviewKind};
    use serde_json::json;

    fn request(question: &str, options: &[&str]) -> AskUserRequest {
        AskUserRequest {
            question: question.to_string(),
            options: options.iter().map(|o| o.to_string()).collect(),
            allow_freeform: true,
            questions: Vec::new(),
        }
    }

    // ── The multi-question format (decision 10.3) ─────────────────────────

    fn multi_call() -> serde_json::Value {
        json!({
            "questions": [
                {
                    "header": "Diseño",
                    "question": "¿Cómo pinto la cabecera?",
                    "options": [
                        {
                            "label": "Dos columnas",
                            "description": "Opciones a la izquierda",
                            "preview": {"type": "text", "content": "┌────┐ ┌────┐\n│ uno│ │dos │\n└────┘ └────┘"}
                        },
                        {"label": "Una columna"}
                    ]
                },
                {
                    "header": "Idioma",
                    "question": "¿En qué idioma escribo los textos nuevos?",
                    "multiple": true,
                    "options": [
                        {"label": "Español"},
                        {"label": "Inglés", "description": "Los que ya había"}
                    ]
                }
            ]
        })
    }

    #[test]
    fn parses_one_to_four_questions_with_headers_options_and_previews() {
        let request = parse_ask_user_request(&multi_call()).unwrap();
        assert_eq!(request.questions.len(), 2, "both questions travel");
        let first = &request.questions[0];
        assert_eq!(first.header, "Diseño");
        assert_eq!(first.question, "¿Cómo pinto la cabecera?");
        assert_eq!(first.multiple, false);
        assert_eq!(first.options.len(), 2);
        assert_eq!(first.options[0].label, "Dos columnas");
        assert_eq!(
            first.options[0].description.as_deref(),
            Some("Opciones a la izquierda")
        );
        assert_eq!(
            first.options[0].preview,
            Some(AskPreview {
                kind: AskPreviewKind::Text,
                content: "┌────┐ ┌────┐\n│ uno│ │dos │\n└────┘ └────┘".to_string()
            })
        );
        assert_eq!(first.options[1].preview, None, "preview is optional");
        let second = &request.questions[1];
        assert!(second.multiple, "a question may take several answers");
    }

    #[test]
    fn the_legacy_single_question_still_parses() {
        let request = parse_ask_user_request(&json!({
            "question": "¿Sigo?",
            "options": ["sí", "no"]
        }))
        .unwrap();
        // The legacy shape stays exactly as it was: `questions` empty is
        // what tells the loop to run today's single-question path.
        assert!(request.questions.is_empty());
        assert_eq!(request.question, "¿Sigo?");
        assert_eq!(request.options, vec!["sí".to_string(), "no".to_string()]);
        assert!(request.allow_freeform);
    }

    #[test]
    fn a_fifth_question_is_refused() {
        let mut call = multi_call();
        call["questions"]
            .as_array_mut()
            .unwrap()
            .push(json!({"header": "X", "question": "¿...?", "options": [{"label": "a"}, {"label": "b"}]}));
        let call = {
            let mut call = call;
            let list = call["questions"].as_array_mut().unwrap();
            while list.len() < MAX_ASK_QUESTIONS {
                list.push(json!({"header": "X", "question": "¿...?", "options": [{"label": "a"}, {"label": "b"}]}));
            }
            list.push(json!({"header": "X", "question": "¿...?", "options": [{"label": "a"}, {"label": "b"}]}));
            call
        };
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains('4'), "the limit is named: {error}");
    }

    #[test]
    fn a_question_needs_two_to_four_options() {
        for count in [0usize, 1, 5] {
            let mut options = Vec::new();
            for _ in 0..count {
                options.push(json!({"label": "a"}));
            }
            let call = json!({
                "questions": [{"header": "X", "question": "¿...?", "options": options}]
            });
            let error = parse_ask_user_request(&call)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("2") && error.contains('4'),
                "count {count} must name the 2-4 rule: {error}"
            );
        }
    }

    #[test]
    fn previews_are_only_for_single_answer_questions() {
        let call = json!({
            "questions": [{
                "header": "X",
                "question": "¿...?",
                "multiple": true,
                "options": [
                    {"label": "a", "preview": {"type": "text", "content": "dibujo"}},
                    {"label": "b"}
                ]
            }]
        });
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains("single"), "{error}");
    }

    #[test]
    fn both_formats_at_once_are_refused() {
        let mut call = multi_call();
        call["question"] = json!("¿Sigo?");
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains("either"), "{error}");
    }

    #[test]
    fn the_new_format_requires_a_header() {
        let call = json!({
            "questions": [{"question": "¿...?", "options": [{"label": "a"}, {"label": "b"}]}]
        });
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains("header"), "{error}");
    }

    #[test]
    fn a_preview_needs_a_known_kind_and_content() {
        let call = json!({
            "questions": [{
                "header": "X",
                "question": "¿...?",
                "options": [
                    {"label": "a", "preview": {"type": "png", "content": "x"}},
                    {"label": "b"}
                ]
            }]
        });
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains("preview"), "{error}");

        let call = json!({
            "questions": [{
                "header": "X",
                "question": "¿...?",
                "options": [
                    {"label": "a", "preview": {"type": "html", "content": "   "}},
                    {"label": "b"}
                ]
            }]
        });
        let error = parse_ask_user_request(&call).unwrap_err().to_string();
        assert!(error.contains("preview"), "{error}");
    }

    #[test]
    fn a_preview_has_a_size_cap() {
        let big = "x".repeat(blazer_common::ask::MAX_PREVIEW_CHARS + 1);
        let call = json!({
            "questions": [{
                "header": "X",
                "question": "¿...?",
                "options": [
                    {"label": "a", "preview": {"type": "text", "content": big}},
                    {"label": "b"}
                ]
            }]
        });
        assert!(parse_ask_user_request(&call)
            .unwrap_err()
            .to_string()
            .contains("preview"));
    }

    #[test]
    fn every_answer_travels_together_and_reads_back() {
        let request = parse_ask_user_request(&multi_call()).unwrap();
        let answers = vec![
            AskAnswer {
                question: 0,
                selected: vec![0],
                text: "Dos columnas".to_string(),
            },
            AskAnswer {
                question: 1,
                selected: vec![0, 1],
                text: "Español, Inglés".to_string(),
            },
        ];
        let normalized = normalize_ask_answers(&request, &answers);
        let output = render_ask_user_answers(&request, &normalized);
        assert_eq!(
            output,
            "Question 1: ¿Cómo pinto la cabecera?\nAnswer 1: Dos columnas\nSelected options 1: 1\n\n\
             Question 2: ¿En qué idioma escribo los textos nuevos?\nAnswer 2: Español, Inglés\nSelected options 2: 1, 2\n"
        );
        let read_back = parse_ask_user_answers(&output).expect("it reads back");
        assert_eq!(read_back.len(), 2);
        assert_eq!(read_back[0].question, "¿Cómo pinto la cabecera?");
        assert_eq!(read_back[0].answer, "Dos columnas");
        assert_eq!(read_back[0].selected, vec![0]);
        assert_eq!(read_back[1].selected, vec![0, 1]);
    }

    #[test]
    fn a_free_typed_answer_and_an_unanswered_question_render_too() {
        let request = parse_ask_user_request(&multi_call()).unwrap();
        let answers = vec![AskAnswer {
            question: 0,
            selected: vec![],
            text: "la que decidas tú".to_string(),
        }];
        let normalized = normalize_ask_answers(&request, &answers);
        let output = render_ask_user_answers(&request, &normalized);
        assert!(
            output.contains("Answer 1: la que decidas tú"),
            "free text answers: {output}"
        );
        assert!(
            output.contains("Answer 2: (sin respuesta)"),
            "the person skipped the second one: {output}"
        );
    }

    #[test]
    fn selected_indices_are_matched_against_their_options() {
        let request = parse_ask_user_request(&multi_call()).unwrap();
        // The host may send a bare index for a single answer; the labels are
        // what the model reads.
        let answers = vec![AskAnswer {
            question: 0,
            selected: vec![1],
            text: String::new(),
        }];
        let normalized = normalize_ask_answers(&request, &answers);
        assert_eq!(normalized[0].text, "Una columna");
        // An out-of-range selection is dropped, not trusted.
        let answers = vec![AskAnswer {
            question: 0,
            selected: vec![7],
            text: String::new(),
        }];
        let normalized = normalize_ask_answers(&request, &answers);
        assert_eq!(normalized[0].text, "", "no option was picked");
    }

    #[test]
    fn max_options_matches_the_wire_constant() {
        assert_eq!(MAX_ASK_OPTIONS, 4);
        assert_eq!(MAX_ASK_QUESTIONS, 4);
    }

    #[test]
    fn the_recorded_answer_reads_back_as_written() {
        let request = request("¿Cuál?\nRespuesta: la que sea", &["uno", "dos"]);
        for (answer, selected) in [
            ("dos", Some(1)),
            ("algo libre", None),
            ("varias\nlíneas", None),
            ("Selected option: 7 pero tecleado", None),
        ] {
            let output = render_ask_user_response(&request, answer, selected);
            assert_eq!(
                parse_ask_user_answer(&request.question, &output),
                Some((answer.to_string(), selected)),
                "{output:?}"
            );
        }
    }

    #[test]
    fn output_that_is_not_an_answer_does_not_parse() {
        assert_eq!(
            parse_ask_user_answer("¿Cuál?", "Error: AskUser no está disponible"),
            None
        );
        assert_eq!(parse_ask_user_answer("¿Cuál?", "Seguimos"), None);
    }

    #[test]
    fn parse_request_defaults_freeform() {
        let request = parse_ask_user_request(&json!({
            "question": "Choose one",
            "options": ["a", "b"]
        }))
        .unwrap();
        assert_eq!(request.question, "Choose one");
        assert_eq!(request.options, vec!["a", "b"]);
        assert!(request.allow_freeform);
    }

    #[test]
    fn parse_request_none_option_means_freeform_only() {
        let request = parse_ask_user_request(&json!({
            "question": "Describe it",
            "options": ["none"],
            "allow_freeform": false
        }))
        .unwrap();
        assert!(request.options.is_empty());
        assert!(request.allow_freeform);
    }

    #[test]
    fn parse_request_keeps_freeform_even_if_false_was_sent() {
        let request = parse_ask_user_request(&json!({
            "question": "Choose one",
            "options": ["alpha", "beta"],
            "allow_freeform": false
        }))
        .unwrap();
        assert_eq!(request.options, vec!["alpha", "beta"]);
        assert!(request.allow_freeform);
    }

    #[test]
    fn normalize_option_index_response() {
        let request = parse_ask_user_request(&json!({
            "question": "Choose one",
            "options": ["alpha", "beta"],
            "allow_freeform": false
        }))
        .unwrap();
        let (answer, index) = normalize_ask_user_response(&request, "2").unwrap();
        assert_eq!(answer, "beta");
        assert_eq!(index, Some(1));
    }

    #[test]
    fn normalize_freeform_response_with_listed_options() {
        let request = parse_ask_user_request(&json!({
            "question": "Anything else?",
            "options": ["yes", "no"],
            "allow_freeform": false
        }))
        .unwrap();
        let (answer, index) = normalize_ask_user_response(&request, "depende").unwrap();
        assert_eq!(answer, "depende");
        assert_eq!(index, None);
    }
}
