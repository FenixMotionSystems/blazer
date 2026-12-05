//! What `@` offers, and how it is ranked.
//!
//! Three kinds of thing, one list (the maintainer, 03-12): the files of the project the
//! session is for, the documents this machine keeps for the agent under
//! `~/.blazer`, and — in server mode — what the server's library holds. They are
//! shown together and chosen the same way, each row saying where it comes from,
//! because to the person it is one machine: «attach this» is one gesture, not
//! three.
//!
//! The search is fuzzy: `infpr` finds `docs/informe-pruebas.md`, accents and
//! case do not matter, and a match at the start of a word beats one buried in
//! the middle. That is what the design of 03-12 asked for and what every other
//! harness does; the old `contains` + alphabetical list made a big project
//! unusable.
//!
//! No `App` here: the ranking and the folder walk are pure so they can be
//! tested without a terminal.

use std::path::{Path, PathBuf};

/// How many editor documents `~/.blazer` contributes at most. A machine with
/// years of sessions must not turn the menu into a file manager.
const MAX_BLAZER_ITEMS: usize = 300;

/// Where a hit comes from. Shown as a word on its row, never as a colour alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MentionOrigin {
    /// A file inside the project this session is for.
    Project,
    /// A note or document this machine keeps for the agent, under `~/.blazer`.
    Blazer,
    /// Something the server's library holds (only in server mode).
    Server,
}

impl MentionOrigin {
    /// The word the row carries. Screen text, so both languages.
    pub(crate) fn label(self, lang: &str) -> &'static str {
        match (self, lang) {
            (Self::Project, "es") => "proyecto",
            (Self::Project, _) => "project",
            (Self::Blazer, "es") => "blazer",
            (Self::Blazer, _) => "blazer",
            (Self::Server, "es") => "servidor",
            (Self::Server, _) => "server",
        }
    }
}

/// One thing a `@` can cite.
#[derive(Clone, Debug)]
pub(crate) struct MentionHit {
    /// What the row says, and what the composer would show before it becomes a
    /// chip: a path relative to the project, `memory/notes.md`, `informe.pdf ·
    /// Presupuesto`.
    pub(crate) label: String,
    /// Where the bytes are on this machine. `None` for an item that still lives
    /// on the server, which is fetched when it is picked.
    pub(crate) path: Option<PathBuf>,
    pub(crate) origin: MentionOrigin,
    /// Identity of a server item, for the fetch that turns it into a local file.
    pub(crate) remote: Option<RemoteItem>,
    /// Whether the bytes are a picture, which rides as an image attachment
    /// instead of as text.
    pub(crate) image: bool,
}

/// A library item that lives on the server.
#[derive(Clone, Debug)]
pub(crate) struct RemoteItem {
    pub(crate) session_id: String,
    pub(crate) item_id: String,
    /// `model` for what an agent published, `user` for an upload.
    pub(crate) origin: String,
    pub(crate) name: String,
}

/// Accents and case out of the way, the same fold the web's filter does.
pub(crate) fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => out.push('a'),
            'é' | 'è' | 'ê' | 'ë' => out.push('e'),
            'í' | 'ì' | 'î' | 'ï' => out.push('i'),
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => out.push('o'),
            'ú' | 'ù' | 'û' | 'ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'ñ' => out.push('n'),
            'ç' => out.push('c'),
            'ł' => out.push('l'),
            'ß' => out.push_str("ss"),
            _ => out.push(c),
        }
    }
    out
}

/// How well `query` matches `candidate`, or `None` when it does not.
///
/// A subsequence match — every char of the query in order — scored so the
/// obvious answer comes first: a char at the start of a word is worth more than
/// one in the middle, two in a row more than two apart, and a prefix of the
/// file name more than anything else.
pub(crate) fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query = fold(query);
    let candidate_folded = fold(candidate);
    if query.is_empty() {
        return Some(0);
    }
    let mut score = 0i32;
    let mut chars = candidate_folded.chars().enumerate();
    let mut previous: Option<usize> = None;
    for wanted in query.chars() {
        let mut found = None;
        for (index, ch) in chars.by_ref() {
            if ch == wanted {
                found = Some(index);
                break;
            }
        }
        let index = found?;
        score += 1;
        let before = candidate_folded[..index].chars().next_back();
        if index == 0 || matches!(before, Some('/') | Some('_') | Some('-') | Some(' ') | Some('.'))
        {
            score += 8;
        }
        if previous.is_some_and(|p| p + 1 == index) {
            score += 4;
        }
        previous = Some(index);
    }
    // The file name starting with what was typed is what a person usually means.
    let file_name = candidate_folded
        .rsplit('/')
        .next()
        .unwrap_or(candidate_folded.as_str());
    if file_name.starts_with(&query) {
        score += 20;
    }
    Some(score)
}

/// The labels that match, as their positions, best first. Ties break on the
/// shorter label, then alphabetically, so the list does not jump around between
/// keystrokes.
///
/// Works on labels and not on `&[MentionHit]` because the menu is three lists
/// shown as one — the project's files, `~/.blazer`, the server's library — and
/// the caller must not have to copy them together on every keystroke.
pub(crate) fn rank_labels<'a>(
    labels: impl Iterator<Item = &'a str>,
    query: &str,
) -> Vec<usize> {
    let labels: Vec<&str> = labels.collect();
    let mut scored: Vec<(usize, i32)> = labels
        .iter()
        .enumerate()
        .filter_map(|(index, label)| fuzzy_score(query, label).map(|score| (index, score)))
        .collect();
    scored.sort_by(|(left_index, left_score), (right_index, right_score)| {
        right_score.cmp(left_score).then_with(|| {
            labels[*left_index]
                .len()
                .cmp(&labels[*right_index].len())
                .then_with(|| labels[*left_index].cmp(labels[*right_index]))
        })
    });
    scored.into_iter().map(|(index, _)| index).collect()
}

/// The hits that match, best first. Only the tests ask for the whole slice;
/// the menu ranks three lists as one and uses [`rank_labels`].
#[cfg(test)]
pub(crate) fn rank(hits: &[MentionHit], query: &str) -> Vec<usize> {
    rank_labels(hits.iter().map(|hit| hit.label.as_str()), query)
}

/// The `@` being typed at the cursor, and where it starts.
///
/// Only at the start of a word: `user@example.com` is an address, not a mention,
/// and a filter that opened inside one was one of the 12-11 complaints.
pub(crate) fn mention_query(input: &str, cursor: usize) -> Option<(usize, String)> {
    let cursor = cursor.min(input.len());
    let before = &input[..cursor];
    let at = before.rfind('@')?;
    // Nothing, or whitespace, before the `@`.
    if !before[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace)
    {
        return None;
    }
    let query = &before[at + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at, query.to_string()))
}

/// The documents `~/.blazer` holds that are worth citing: the notes the agent
/// reads (this machine's memory, this project's memory), the skills index, the
/// plans of this workspace and the artifacts of this session, when there are
/// any.
///
/// Not the sessions' transcripts: citing a previous chat is phase 2 (the model
/// would need a tool to read it) and is written down in `relevos/PENDIENTES.md`.
pub(crate) fn blazer_documents(
    blazer_dir: &Path,
    workspace_memory: &Path,
    session_dir: Option<&Path>,
) -> Vec<MentionHit> {
    let mut hits = Vec::new();
    for root in [
        Some(workspace_memory),
        Some(&blazer_dir.join("memory")),
        session_dir.map(|dir| dir.join("artifacts")).as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        collect_files(root, root, &mut hits, MAX_BLAZER_ITEMS);
    }
    let skills = blazer_dir.join("SKILLS.md");
    if skills.is_file() && hits.len() < MAX_BLAZER_ITEMS {
        hits.push(MentionHit {
            label: "SKILLS.md".to_string(),
            path: Some(skills),
            origin: MentionOrigin::Blazer,
            remote: None,
            image: false,
        });
    }
    hits
}

/// Walk `root` and append every file, labelled by its path relative to it. The
/// cap is the caller's: a folder with ten thousand notes stops here.
fn collect_files(root: &Path, base: &Path, hits: &mut Vec<MentionHit>, cap: usize) {
    if hits.len() >= cap {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|entry| entry.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if hits.len() >= cap {
            return;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_files(&path, base, hits, cap);
            continue;
        }
        let label = path
            .strip_prefix(base)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let image = crate::tui::image_utils::is_image_path(&label);
        hits.push(MentionHit {
            label,
            path: Some(path),
            origin: MentionOrigin::Blazer,
            remote: None,
            image,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(label: &str) -> MentionHit {
        MentionHit {
            label: label.to_string(),
            path: Some(PathBuf::from(format!("/tmp/{label}"))),
            origin: MentionOrigin::Project,
            remote: None,
            image: false,
        }
    }

    #[test]
    fn folding_ignores_accents_and_case_in_the_languages_around_us() {
        assert_eq!(fold("Informe_Q3.PDF"), "informe_q3.pdf");
        assert_eq!(fold("Camión"), "camion");
        assert_eq!(fold("Größe"), "grosse");
        assert_eq!(fold("Señal"), "senal");
    }

    #[test]
    fn a_fuzzy_search_finds_what_the_old_contains_search_missed() {
        // Scattered letters, in order: this is the case that made a big project
        // unusable with `contains`.
        assert!(fuzzy_score("infpr", "docs/informe-pruebas.md").is_some());
        assert!(fuzzy_score("cancion", "musica/canción.mp3").is_some());
        // Out of order is not a match.
        assert!(fuzzy_score("rpinf", "docs/informe-pruebas.md").is_none());
    }

    #[test]
    fn the_obvious_file_comes_first() {
        let hits = vec![
            hit("docs/informe-pruebas.md"),
            hit("informe.pdf"),
            hit("notas/informe-final.md"),
        ];
        let ranked = rank(&hits, "informe");
        assert_eq!(ranked[0], 1, "the file named after it wins: {ranked:?}");
        // A match at the start of a word beats one inside a word.
        let inside = vec![hit("xinforme.md"), hit("a/informe.md")];
        assert_eq!(rank(&inside, "informe")[0], 1);
    }

    #[test]
    fn the_at_that_opens_the_menu_is_one_at_the_start_of_a_word() {
        assert_eq!(mention_query("mira @inf", 9), Some((5, "inf".to_string())));
        assert_eq!(mention_query("@", 1), Some((0, String::new())));
        assert_eq!(mention_query("uno\ndos @pre", 12), Some((8, "pre".to_string())));
        // An address is not a mention, and neither is a path.
        assert_eq!(mention_query("user@example.com", 16), None);
        assert_eq!(mention_query("/home/javi@host", 15), None);
        // A space after the `@` means the person moved on.
        assert_eq!(mention_query("@informe y", 11), None);
        // The one under the cursor wins.
        assert_eq!(mention_query("a @uno b @dos", 13), Some((9, "dos".to_string())));
    }

    #[test]
    fn an_empty_query_offers_everything_and_nothing_matching_is_empty() {
        let hits = vec![hit("a.md"), hit("b.rs")];
        assert_eq!(rank(&hits, "").len(), 2);
        assert!(rank(&hits, "zzz").is_empty());
    }

    #[test]
    fn ties_are_stable_between_keystrokes() {
        let hits = vec![hit("b/nota.md"), hit("a/nota.md")];
        assert_eq!(rank(&hits, "nota"), rank(&hits, "nota"));
    }

    #[test]
    fn the_blazer_folder_offers_its_notes_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let blazer = dir.path().join(".blazer");
        let memory = blazer.join("memory");
        let workspace_memory = dir.path().join("ws-memory");
        std::fs::create_dir_all(&memory).unwrap();
        std::fs::create_dir_all(&workspace_memory).unwrap();
        std::fs::write(memory.join("gustos.md"), "le gusta el café\n").unwrap();
        std::fs::write(workspace_memory.join("proyecto.md"), "usa bun\n").unwrap();
        std::fs::write(blazer.join("SKILLS.md"), "# skills\n").unwrap();
        // Hidden files are noise, not citables.
        std::fs::write(memory.join(".oculto.md"), "no\n").unwrap();
        let session = dir.path().join("session");
        std::fs::create_dir_all(session.join("artifacts")).unwrap();
        std::fs::write(session.join("artifacts/informe.md"), "publicado\n").unwrap();

        let hits = blazer_documents(&blazer, &workspace_memory, Some(&session));
        let labels: Vec<&str> = hits.iter().map(|hit| hit.label.as_str()).collect();

        assert!(labels.contains(&"gustos.md"), "{labels:?}");
        assert!(labels.contains(&"proyecto.md"), "{labels:?}");
        assert!(labels.contains(&"SKILLS.md"), "{labels:?}");
        assert!(labels.contains(&"informe.md"), "the session's artifacts: {labels:?}");
        assert!(!labels.contains(&".oculto.md"), "{labels:?}");
        assert!(hits.iter().all(|hit| hit.origin == MentionOrigin::Blazer));
        assert!(hits.iter().all(|hit| hit.path.is_some()));
    }

    #[test]
    fn a_missing_folder_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let hits = blazer_documents(
            &dir.path().join("nada"),
            &dir.path().join("tampoco"),
            Some(&dir.path().join("sesion")),
        );
        assert!(hits.is_empty());
    }

    #[test]
    fn each_origin_says_where_it_comes_from_in_both_languages() {
        assert_eq!(MentionOrigin::Project.label("es"), "proyecto");
        assert_eq!(MentionOrigin::Project.label("en"), "project");
        assert_eq!(MentionOrigin::Server.label("es"), "servidor");
        assert_eq!(MentionOrigin::Server.label("en"), "server");
    }
}
