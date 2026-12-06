//! Whether a reply is in the language the conversation is being held in.
//!
//! On 06-12 one closing reply of a Spanish conversation came out entirely in
//! English — 2,090 characters the person had to translate to find out what had
//! been delivered. The prompt asks for the person's language, and it is not
//! enough: the failure lands exactly on the message that summarizes the work.
//!
//! So this is the cheap second line of defence the report asked for. No extra
//! model, no library: function words. Every language has a few dozen words that
//! appear in every paragraph and almost nowhere else (`de, la, que, el, en` /
//! `the, of, and, to, in`), and counting them separates Spanish prose from
//! English prose at paragraph length with very few mistakes. It reads only the
//! text and answers "I do not know" whenever the sample is short or the margin
//! is thin, so it can never be the reason a reply is rewritten on a guess.
//!
//! It is deliberately narrow: only Spanish and English are told apart, and the
//! answer only ever causes ONE retry of a long reply in the wrong one of those
//! two. Everything else (a reply in Catalan, a table of numbers, four words of
//! English inside Spanish) is left alone.

/// The two languages this can tell apart. Anything else answers `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Spanish,
    English,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Spanish => "Spanish",
            Self::English => "English",
        }
    }
}

/// Shorter text than this is mostly names, numbers, code and file paths: there
/// is not enough prose to count, and a false positive costs a whole reply.
const MIN_REPLY_CHARS: usize = 240;

/// How many function words the winner needs before this answers at all.
const MIN_HITS: usize = 5;

/// Words that appear in every Spanish paragraph and rarely in an English one.
/// Function words only: no `no`, no `a`, no `e`, which both languages use.
const SPANISH: &[&str] = &[
    "de", "la", "que", "el", "en", "los", "las", "del", "una", "por", "con", "para", "es", "se",
    "su", "al", "lo", "como", "más", "pero", "este", "esta", "hay", "muy", "cuando", "también",
    "sin", "sobre", "sus", "le", "ya", "porque", "entre", "cuál", "esto", "eso", "desde", "todo",
    "donde", "mientras", "ser", "son", "está", "están", "tiene", "hace", "puede", "sólo", "cada",
];

/// The same, for English.
const ENGLISH: &[&str] = &[
    "the", "of", "and", "to", "in", "is", "that", "for", "it", "with", "you", "this", "on", "be",
    "as", "are", "was", "not", "have", "from", "at", "or", "by", "but", "they", "we", "when",
    "what", "so", "if", "will", "would", "there", "their", "which", "has", "had", "can", "your",
    "all", "one", "about", "into", "than", "them", "these", "also", "should", "could", "does",
];

/// Count whole words. Simple case folding and no accent stripping: `más` and
/// `mas` are different words and both are common enough to leave alone.
fn count_words(text: &str, words: &[&str]) -> usize {
    let mut hits = 0;
    let mut current = String::new();
    let mut counting = |word: &str| {
        if words.contains(&word) {
            hits += 1;
        }
    };
    for c in text.chars() {
        if c.is_alphanumeric() || c == '\'' {
            for lower in c.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            counting(&std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        counting(&current);
    }
    hits
}

/// The language of `text`, or `None` when the sample is too short or the two
/// counts are too close to call.
pub fn detect(text: &str) -> Option<Language> {
    let spanish = count_words(text, SPANISH);
    let english = count_words(text, ENGLISH);
    let (winner, hits, other) = if spanish >= english {
        (Language::Spanish, spanish, english)
    } else {
        (Language::English, english, spanish)
    };
    if hits < MIN_HITS {
        return None;
    }
    // Two to one, so a Spanish reply that quotes an English error message is
    // still Spanish.
    if hits < other * 2 {
        return None;
    }
    Some(winner)
}

/// The language the person is writing in, from their own messages (host notes
/// and our own replies say nothing about it). Recent messages weigh more: a
/// conversation that started in English and went on in Spanish is a Spanish one.
pub fn conversation_language<'a, I>(messages: I) -> Option<Language>
where
    I: IntoIterator<Item = &'a str>,
{
    let texts: Vec<&str> = messages.into_iter().collect();
    for window in [texts.as_slice(), &texts[texts.len().saturating_sub(4)..]] {
        let joined = window.join("\n");
        if let Some(language) = detect(&joined) {
            return Some(language);
        }
        if !window.is_empty() && window.len() == texts.len() {
            break;
        }
    }
    None
}

/// Whether `reply` is long enough and clear enough to be worth rewriting: it is
/// confidently in `expected`'s rival.
pub fn is_in_the_wrong_language(reply: &str, expected: Language) -> bool {
    if reply.chars().count() < MIN_REPLY_CHARS {
        return false;
    }
    matches!(detect(reply), Some(found) if found != expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The closing reply of 06-12 (`:145`), trimmed: the whole answer in
    /// English after a conversation held in Spanish.
    const THE_ENGLISH_CLOSING: &str = "Done! The notebook is published, with Option B fully \
        resolved and verified end to end. I rebuilt the generator, ran every cell, and checked \
        the numbers against the real output. The report is in artifacts/ and the cells with the \
        confusion matrix are the ones we agreed on. If you want, I can also add a short summary \
        of what changed to the top of the notebook, so the person reading it does not have to \
        diff the two versions.";

    const A_SPANISH_CLOSING: &str = "Listo. El notebook está publicado, con la opción B \
        resuelta y comprobada de punta a punta. Rehice el generador, ejecuté todas las celdas y \
        comparé los números con la salida real. El informe está en artifacts/ y las celdas con \
        la matriz de confusión son las que acordamos. Si quieres, añado también un resumen \
        corto de lo que cambió al principio del notebook, para que quien lo lea no tenga que \
        comparar las dos versiones.";

    #[test]
    fn the_reply_of_that_day_is_english_and_the_other_one_is_spanish() {
        assert_eq!(detect(THE_ENGLISH_CLOSING), Some(Language::English));
        assert_eq!(detect(A_SPANISH_CLOSING), Some(Language::Spanish));
    }

    #[test]
    fn a_long_reply_in_the_other_language_is_the_one_worth_rewriting() {
        assert!(is_in_the_wrong_language(
            THE_ENGLISH_CLOSING,
            Language::Spanish
        ));
        assert!(!is_in_the_wrong_language(
            A_SPANISH_CLOSING,
            Language::Spanish
        ));
        assert!(is_in_the_wrong_language(
            A_SPANISH_CLOSING,
            Language::English
        ));
        // A short reply is names and numbers: never worth a second request.
        assert!(!is_in_the_wrong_language(
            "Done. See artifacts/x.pdf",
            Language::Spanish
        ));
    }

    #[test]
    fn a_sentence_of_english_inside_spanish_is_not_a_wrong_language_reply() {
        let mixed = format!(
            "{A_SPANISH_CLOSING}\n\nEl error era `Error: no such file or directory` y venía de la \
             ruta del adjunto. Lo he corregido y vuelve a pasar las comprobaciones de la celda de \
             medición, con los mismos números que antes."
        );
        assert_eq!(detect(&mixed), Some(Language::Spanish));
    }

    #[test]
    fn text_without_enough_words_says_nothing() {
        assert_eq!(detect(""), None);
        assert_eq!(detect("artifacts/report.pdf"), None);
        assert_eq!(
            detect("Acierto sentimiento: 80% · tema: 30% · 58.304 tokens"),
            None
        );
    }

    #[test]
    fn the_conversation_speaks_the_language_of_the_person() {
        let person = [
            "Hola, tengo que entregar el ejercicio de la asignatura y no sé por dónde empezar.",
            "Vale, y ¿cómo lo valido sin gastar cuota?",
            "Perfecto, entonces lo dejamos así. Gracias.",
        ];
        assert_eq!(conversation_language(person), Some(Language::Spanish));
        let english = [
            "Hi, I have to hand in the assignment and I do not know where to start.",
            "Ok, and how do I validate it without spending quota?",
        ];
        assert_eq!(conversation_language(english), Some(Language::English));
        // Nothing to go on: no answer, and therefore no retry.
        assert_eq!(conversation_language(Vec::<&str>::new()), None);
        assert_eq!(conversation_language(["ok"]), None);
    }
}
