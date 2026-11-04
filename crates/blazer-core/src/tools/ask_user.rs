use anyhow::Context;
use serde_json::Value;

const FREEFORM_ONLY_SENTINEL: &str = "none";

#[derive(Clone, Debug)]
pub struct AskUserRequest {
    pub question: String,
    pub options: Vec<String>,
    pub allow_freeform: bool,
}

pub fn parse_ask_user_request(args: &Value) -> anyhow::Result<AskUserRequest> {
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
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(question: &str, options: &[&str]) -> AskUserRequest {
        AskUserRequest {
            question: question.to_string(),
            options: options.iter().map(|o| o.to_string()).collect(),
            allow_freeform: true,
        }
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
