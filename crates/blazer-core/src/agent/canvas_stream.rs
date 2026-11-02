//! Live canvas: read a `canvas` call's arguments while they are still arriving.
//!
//! The content of a canvas rides in the call (`content`, 2026-11-02), and
//! providers stream a call's arguments as fragments of a JSON object. To keep
//! the old «watch it being written» effect without the `:::canvas` markers, the
//! agent reads the half-arrived JSON and forwards what `content` holds so far.
//!
//! This is not a JSON parser. It looks for a top-level string field by name and
//! decodes it up to where the text stops, which is all the live view needs; the
//! finished call replaces whatever was shown.

/// What can be read of a canvas call that is still arriving.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartialCanvas {
    pub title: Option<String>,
    pub canvas_type: Option<String>,
    /// The content decoded so far (possibly cut mid-way).
    pub content: String,
}

/// Reads `title`, `type` and the content so far from a canvas call's partial
/// arguments. `None` until `content` has started.
pub fn partial_canvas(args_so_far: &str) -> Option<PartialCanvas> {
    let (content, _) = string_field(args_so_far, "content")?;
    Some(PartialCanvas {
        title: string_field(args_so_far, "title")
            .filter(|(_, complete)| *complete)
            .map(|(s, _)| s),
        canvas_type: string_field(args_so_far, "type")
            .filter(|(_, complete)| *complete)
            .map(|(s, _)| s),
        content,
    })
}

/// The decoded value of the string field `name`, and whether its closing quote
/// has arrived. Looks for `"name"` followed by `:` and an opening quote.
fn string_field(text: &str, name: &str) -> Option<(String, bool)> {
    let key = format!("\"{name}\"");
    let mut search_from = 0;
    while let Some(found) = text[search_from..].find(&key) {
        let after_key = search_from + found + key.len();
        let rest = &text[after_key..];
        let trimmed = rest.trim_start();
        if let Some(after_colon) = trimmed.strip_prefix(':') {
            let value = after_colon.trim_start();
            if let Some(body) = value.strip_prefix('"') {
                return Some(decode_json_string_prefix(body));
            }
        }
        search_from = after_key;
    }
    None
}

/// Decodes a JSON string body (after the opening quote) up to its closing
/// quote, or up to where the text ends. An escape cut at the end is dropped.
fn decode_json_string_prefix(body: &str) -> (String, bool) {
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => return (out, true),
            '\\' => {
                let Some(esc) = chars.next() else {
                    return (out, false);
                };
                match esc {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'b' => out.push('\u{8}'),
                    'f' => out.push('\u{c}'),
                    '/' => out.push('/'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if hex.len() < 4 {
                            return (out, false);
                        }
                        let Ok(code) = u32::from_str_radix(&hex, 16) else {
                            return (out, false);
                        };
                        // A surrogate pair is two \u escapes; half of one is
                        // waited for rather than shown as garbage.
                        if (0xD800..0xDC00).contains(&code) {
                            let mut lookahead = chars.clone();
                            if lookahead.next() == Some('\\') && lookahead.next() == Some('u') {
                                let low: String = lookahead.by_ref().take(4).collect();
                                if low.len() < 4 {
                                    return (out, false);
                                }
                                if let Ok(low) = u32::from_str_radix(&low, 16) {
                                    let combined =
                                        0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
                                    chars = lookahead;
                                    continue;
                                }
                            }
                            return (out, false);
                        }
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_until_content_starts() {
        assert_eq!(partial_canvas(""), None);
        assert_eq!(partial_canvas(r#"{"type": "html", "title": "Pru"#), None);
    }

    #[test]
    fn content_is_read_as_it_arrives_and_cut_mid_way() {
        let p =
            partial_canvas(r#"{"type": "html", "title": "Prueba", "content": "<h1>Ho"#).unwrap();
        assert_eq!(p.content, "<h1>Ho");
        assert_eq!(p.title.as_deref(), Some("Prueba"));
        assert_eq!(p.canvas_type.as_deref(), Some("html"));
    }

    #[test]
    fn escapes_are_decoded_and_a_cut_escape_is_held_back() {
        let p = partial_canvas(r#"{"content": "a\n\"b\" é \\ c\u00"#).unwrap();
        assert_eq!(p.content, "a\n\"b\" é \\ c");
        let p = partial_canvas(r#"{"content": "x\"#).unwrap();
        assert_eq!(p.content, "x");
    }

    #[test]
    fn a_title_still_arriving_is_not_reported() {
        let p = partial_canvas(r#"{"content": "<p>", "title": "Medio tít"#).unwrap();
        assert_eq!(p.content, "<p>");
        assert_eq!(p.title, None);
    }

    #[test]
    fn the_finished_call_reads_whole() {
        let p = partial_canvas(r#"{"content":"<p>hola</p>","type":"html","title":"T"}"#).unwrap();
        assert_eq!(p.content, "<p>hola</p>");
        assert_eq!(p.title.as_deref(), Some("T"));
    }

    #[test]
    fn surrogate_pairs_decode_and_half_of_one_waits() {
        let p = partial_canvas(r#"{"content": "ok 😀!"#).unwrap();
        assert_eq!(p.content, "ok 😀!");
        let p = partial_canvas(r#"{"content": "ok \ud83d"#).unwrap();
        assert_eq!(p.content, "ok ");
    }

    #[test]
    fn a_key_inside_the_content_is_not_mistaken_for_a_field() {
        // The first "content" key is the field; text inside it is not searched.
        let p = partial_canvas(r#"{"content": "say \"title\": \"x\" here"#).unwrap();
        assert_eq!(p.content, "say \"title\": \"x\" here");
    }
}
