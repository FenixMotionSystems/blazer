//! What you typed, remembered across restarts and per project.
//!
//! The composer's history lived in the session, in RAM: closing the TUI forgot
//! every line you had written, and the up arrow walked a list that started
//! empty every morning. It now also lives in `~/.blazer/history.jsonl`, filed
//! under the folder the session was opened in — «what did I ask about this
//! repo» is the question the arrows answer, and another project's questions are
//! noise in the way.
//!
//! Three rules keep the file honest:
//!
//! - **No credentials.** A line that carries a secret is never written, the
//!   same rule the in-memory history follows ([`command_carries_secret`]) plus
//!   a shape check for bare tokens (`sk-…`, `ghp_…`, a long `Bearer`).
//! - **A ceiling.** The file keeps the last [`MAX_LINES`] lines and hands back
//!   the last [`PER_PROJECT`] of one project: an unbounded history is a file
//!   that grows until somebody notices.
//! - **It never fails the turn.** A read-only home, a full disk, a corrupt
//!   line: the message is sent anyway and the history simply misses a line.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::command_carries_secret;

/// Lines the file keeps, every project together.
pub(super) const MAX_LINES: usize = 2_000;
/// Lines one project gets back, most recent last.
pub(super) const PER_PROJECT: usize = 200;
/// Longer than this is a paste, not a question.
const MAX_TEXT: usize = 4_000;

/// One line of the file. `project` is the folder the session was opened in, as
/// an absolute path; a session with no folder is not remembered on disk.
#[derive(serde::Serialize, serde::Deserialize)]
struct Line {
    project: String,
    text: String,
}

/// `~/.blazer/history.jsonl`, or `None` when the home cannot be resolved.
pub(super) fn history_path() -> Option<PathBuf> {
    Some(blazer_core::blazer_dir().join("history.jsonl"))
}

/// A token that is a credential by its shape, even outside a slash command.
fn looks_like_a_credential(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let word = word.trim_matches(|c: char| {
            matches!(c, '"' | '\'' | ',' | '.' | ':' | ';' | '(' | ')' | '[' | ']')
        });
        const PREFIXES: [&str; 6] = ["sk-", "sk_", "pk-", "ghp_", "gho_", "xoxb-"];
        if word.len() > 20 && PREFIXES.iter().any(|prefix| word.starts_with(prefix)) {
            return true;
        }
        // A long unbroken run of key-ish characters: `AKIA…`, a JWT, a base64
        // secret. Words are not like that; tokens are.
        word.len() >= 32
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && !is_a_name_or_a_hash(word)
    })
}

/// Whether a long key-ish run is one of the two shapes a line here is made of
/// rather than a key: a hash (a UUID, a commit sha — hex and dashes) or a name
/// (lowercase words joined by `-`/`_`, like
/// `informe-vibe-lote-62-relay-chatgpt-respuestas-cortadas.md`).
///
/// A key is ONE run of mixed case and digits; a name is words. Treating every
/// 32-character word as a secret meant the lines this project writes most were
/// never filed (03-12), so the shapes are named instead of guessed.
fn is_a_name_or_a_hash(word: &str) -> bool {
    if word.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        return true;
    }
    let pieces: Vec<&str> = word.split(['-', '_']).collect();
    pieces.len() > 1
        && pieces.iter().all(|piece| {
            !piece.is_empty()
                && piece
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.')
        })
}

/// The text worth remembering, or `None` when the line must not be written.
pub(super) fn sanitise(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_TEXT {
        return None;
    }
    if command_carries_secret(text) || looks_like_a_credential(text) {
        return None;
    }
    Some(text)
}

/// Every line filed under `project`, oldest first, at most `cap` of them.
///
/// A line that does not parse is skipped: half a file is better than none.
pub(super) fn load_from(path: &Path, project: &str, cap: usize) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for line in raw.lines() {
        let Ok(entry) = serde_json::from_str::<Line>(line) else {
            continue;
        };
        if entry.project != project {
            continue;
        }
        out.push(entry.text);
    }
    if out.len() > cap {
        out.drain(..out.len() - cap);
    }
    out
}

/// File one line under `project`, trimming the file to its ceiling.
///
/// The text is checked here and not only in [`remember`]: this is the door to
/// the file, and a caller that forgets the rule must not be able to write a key
/// into it.
pub(super) fn remember_in(path: &Path, project: &str, text: &str) {
    let Some(text) = sanitise(text) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }

    let line = match serde_json::to_string(&Line {
        project: project.to_string(),
        text: text.to_string(),
    }) {
        Ok(line) => line,
        Err(_) => return,
    };

    // Appending is the common path; the trim is the rare one.
    let mut file = match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        Ok(file) => file,
        Err(_) => return,
    };
    if writeln!(file, "{line}").is_err() {
        return;
    }
    drop(file);

    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 0 {
        trim_to_ceiling(path);
    }
}

/// Keep the last [`MAX_LINES`] lines of the file.
fn trim_to_ceiling(path: &Path) {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() <= MAX_LINES {
        return;
    }
    let keep = &lines[lines.len() - MAX_LINES..];
    let mut body = keep.join("\n");
    body.push('\n');
    let temp = path.with_extension("jsonl.tmp");
    if std::fs::write(&temp, body).is_err() {
        return;
    }
    let _ = std::fs::rename(&temp, path);
}

/// The file's lines for `project`, most recent last.
pub(super) fn load(project: &str) -> Vec<String> {
    match history_path() {
        Some(path) => load_from(&path, project, PER_PROJECT),
        None => Vec::new(),
    }
}

/// File `text` under `project`, if it may be written at all.
pub(super) fn remember(project: &str, text: &str) {
    if let Some(path) = history_path() {
        remember_in(&path, project, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> tempfile::TempDir {
        tempfile::TempDir::new().expect("a temp dir")
    }

    #[test]
    fn a_line_comes_back_in_the_project_it_was_written_in() {
        let dir = temp();
        let path = dir.path().join("history.jsonl");

        remember_in(&path, "/repos/blazer", "arregla el lote 60");
        remember_in(&path, "/repos/otro", "otra pregunta");
        remember_in(&path, "/repos/blazer", "y la suite");

        assert_eq!(
            load_from(&path, "/repos/blazer", PER_PROJECT),
            vec!["arregla el lote 60", "y la suite"]
        );
        assert_eq!(
            load_from(&path, "/repos/otro", PER_PROJECT),
            vec!["otra pregunta"]
        );
        assert!(load_from(&path, "/repos/ninguno", PER_PROJECT).is_empty());
    }

    /// The arrows only ever need the tail: an old question from another month
    /// is not what somebody pressing ↑ is looking for.
    #[test]
    fn only_the_last_lines_of_a_project_come_back() {
        let dir = temp();
        let path = dir.path().join("history.jsonl");
        for n in 0..10 {
            remember_in(&path, "/p", &format!("línea {n}"));
        }
        let tail = load_from(&path, "/p", 3);
        assert_eq!(tail, vec!["línea 7", "línea 8", "línea 9"]);
    }

    #[test]
    fn the_file_keeps_its_ceiling() {
        let dir = temp();
        let path = dir.path().join("history.jsonl");
        for n in 0..(MAX_LINES + 50) {
            remember_in(&path, "/p", &format!("línea {n}"));
        }
        let raw = std::fs::read_to_string(&path).unwrap();
        let lines = raw.lines().count();
        assert!(
            lines <= MAX_LINES + 1,
            "the file grew past its ceiling: {lines}"
        );
        // And what is left is the newest, not the oldest.
        assert!(raw.contains(&format!("línea {}", MAX_LINES + 49)));
    }

    /// A key typed into the box was executed but never remembered, in memory.
    /// The file follows the same rule, and adds the shapes a bare token has.
    #[test]
    fn nothing_that_carries_a_credential_is_written() {
        let dir = temp();
        let path = dir.path().join("history.jsonl");

        for secret in [
            "/key fal sk-live-1234567890abcdef",
            "/provider api-key openai sk-proj-abcdefghijklmnop",
            "/login usuario mi-contraseña",
            "usa sk-proj-abcdefghijklmnopqrstuvwxyz0123456789 para esto",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        ] {
            assert_eq!(sanitise(secret), None, "«{secret}» must not be stored");
            remember_in(&path, "/p", secret);
        }
        assert!(
            !path.exists(),
            "a file was created for lines that should never be written"
        );
        // The rule is about secrets, not about slashes.
        assert_eq!(sanitise("/status"), Some("/status"));
        assert_eq!(sanitise("   "), None);
        assert_eq!(sanitise(&"x".repeat(MAX_TEXT + 1)), None);
    }

    #[test]
    fn a_line_that_does_not_parse_does_not_take_the_file_with_it() {
        let dir = temp();
        let path = dir.path().join("history.jsonl");
        std::fs::write(
            &path,
            "not json at all\n{\"project\":\"/p\",\"text\":\"buena\"}\n",
        )
        .unwrap();
        assert_eq!(load_from(&path, "/p", PER_PROJECT), vec!["buena"]);
    }

    #[test]
    fn a_missing_file_is_an_empty_history() {
        let dir = temp();
        assert!(load_from(&dir.path().join("nada.jsonl"), "/p", 10).is_empty());
    }

    /// The whole point, end to end: a line typed in one run is recalled by the
    /// up arrow in the next one, in the same project and nowhere else.
    #[test]
    fn the_up_arrow_recalls_a_line_from_the_previous_run() {
        use crate::tui::App;

        let home = crate::tui::test_env::HomeGuard::new();
        std::fs::write(
            history_path().unwrap(),
            "",
        )
        .ok();
        super::remember("/repos/blazer", "lo que pregunté ayer");

        let mut app = App::default();
        {
            let session = app.active_session_mut().expect("default session");
            session.workspace_dir = Some(std::path::PathBuf::from("/repos/blazer"));
        }
        assert!(app.active_session().unwrap().input_history.is_empty());

        assert!(app.history_prev(), "the up arrow found nothing");

        assert_eq!(app.active_session().unwrap().input, "lo que pregunté ayer");
        drop(home);
    }

    /// 03-12: the file was read only when the in-memory list was empty, which
    /// is true exactly once — before the first message of the session. From
    /// then on the arrows answered from what this run had written, and the two
    /// hundred lines of yesterday were invisible.
    #[test]
    fn the_up_arrow_still_reaches_yesterday_after_a_message_was_sent_today() {
        use crate::tui::App;

        let home = crate::tui::test_env::HomeGuard::new();
        super::remember("/repos/blazer", "lo que pregunté ayer");

        let mut app = App::default();
        {
            let session = app.active_session_mut().expect("default session");
            session.workspace_dir = Some(std::path::PathBuf::from("/repos/blazer"));
            // What sending a message leaves behind, without the disk.
            session.input_history.push("lo de hoy".to_string());
        }

        assert!(app.history_prev());
        assert_eq!(app.active_session().unwrap().input, "lo de hoy");
        assert!(
            app.history_prev(),
            "the line from yesterday has to be behind today's"
        );
        assert_eq!(app.active_session().unwrap().input, "lo que pregunté ayer");
        drop(home);
    }

    /// The same, through Ctrl+R: the search has to see the file too, not only
    /// the lines of this run.
    #[test]
    fn ctrl_r_finds_yesterday_after_a_message_was_sent_today() {
        use crate::tui::App;

        let home = crate::tui::test_env::HomeGuard::new();
        super::remember("/repos/blazer", "arregla el lote 62");

        let mut app = App::default();
        {
            let session = app.active_session_mut().expect("default session");
            session.workspace_dir = Some(std::path::PathBuf::from("/repos/blazer"));
            session.input_history.push("hola".to_string());
        }

        assert!(app.history_search_open(), "the search opens");
        for ch in "lote".chars() {
            assert!(app.history_search_type(ch));
        }
        assert_eq!(app.active_session().unwrap().input, "arregla el lote 62");
        drop(home);
    }

    /// 03-12: any line with a 32-character «word» was treated as a credential,
    /// which here is the name of a report or a session id — the lines that are
    /// written most. What looks like a key still stays out.
    #[test]
    fn the_names_and_ids_this_project_writes_are_not_credentials() {
        for line in [
            "mira el informe-vibe-lote-62-relay-chatgpt-respuestas-cortadas.md",
            "/repos/blazer/intern/relevos/informe-vibe-lote-62-relay-respuestas-cortadas.md",
            "la sesión 8f14e45f-ceea-467a-9f47-3f0a2b1c9d11 no abre",
            "commit 9a2f1c4be7d3f5a6b8c9d0e1f2a3b4c5d6e7f809",
            "revisa prompt-history-and-the-up-arrow.md",
            "el archivo compilado es libblazer_common-9f14e45fceea467a.rlib",
        ] {
            assert_eq!(sanitise(line), Some(line), "«{line}» must be stored");
        }
        for secret in [
            "usa sk-proj-abcdefghijklmnopqrstuvwxyz0123456789 para esto",
            "el token es eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dBjftJeZ4CVPmB92K27uhbUJU1p1r_wW1gFWFOEjXk",
            "la clave es AKIAIOSFODNN7EXAMPLEQ1W2E3R4T5Y6",
            "Bearer QmFzZTY0LXNlY3JldC1rZXktZm9yLXRlc3RzLTEyMzQ1Ng",
        ] {
            assert_eq!(sanitise(secret), None, "«{secret}» must not be stored");
        }
    }

    #[test]
    fn another_project_does_not_show_up_in_this_one() {
        use crate::tui::App;

        let home = crate::tui::test_env::HomeGuard::new();
        super::remember("/repos/otro", "no es mía");

        let mut app = App::default();
        {
            let session = app.active_session_mut().expect("default session");
            session.workspace_dir = Some(std::path::PathBuf::from("/repos/blazer"));
        }
        assert!(!app.history_prev(), "another project's line came through");
        assert!(app.active_session().unwrap().input.is_empty());
        drop(home);
    }
}
