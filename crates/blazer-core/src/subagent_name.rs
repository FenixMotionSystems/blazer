//! One name per sub-agent, chosen at birth in the core.
//!
//! The TUI used to invent the name when it opened a panel, so the same agent
//! answered to three different handles: the TUI's made-up name, the
//! coordinator's «a, b, c», and its uuid. The name now belongs to the agent:
//! the coordinator may propose one, otherwise it is picked from this list and
//! persisted in the agent's `agent.json`, which is what every surface reads —
//! and what a reopened session reads back.

use std::path::Path;

/// Real stars and constellations, one per line, lowercase: the pool a member
/// is named from. It is a file rather than a literal so the list can be read
/// and edited like the reference material it is (see the file's own header).
static NAMES_FILE: &str = include_str!("../assets/agent_names.txt");

/// The names the pool offers, in file order.
pub fn names() -> impl Iterator<Item = &'static str> {
    NAMES_FILE
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

/// The name as a person reads it: the identifier travels lowercase (`vega`,
/// `vega-2`) because it is also an address, and the screen lifts its first
/// letter (`Vega`).
pub fn display_name(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A fresh random index. A v4 uuid is the platform's own randomness and is
/// already in use for ids, so the pool does not pull in another crate for it.
fn random_index(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let bytes = uuid::Uuid::new_v4();
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes.as_bytes()[..8]);
    (u64::from_le_bytes(raw) % len as u64) as usize
}

/// One of the free names, drawn at random.
///
/// When every name is taken, the pool starts again with a number — `vega-2`,
/// `vega-3` — never a nameless agent and never a silent duplicate.
pub fn pick_name(in_use: impl Fn(&str) -> bool) -> String {
    let free: Vec<&str> = names().filter(|name| !in_use(name)).collect();
    if let Some(name) = free.get(random_index(free.len())) {
        return (*name).to_string();
    }
    (2..)
        .find_map(|round| {
            let candidates: Vec<String> = names().map(|name| format!("{name}-{round}")).collect();
            let free: Vec<&String> = candidates.iter().filter(|n| !in_use(n)).collect();
            free.get(random_index(free.len()))
                .map(|name| (*name).to_string())
        })
        .expect("every round hands out every name once, so some round has a free one")
}

/// La etiqueta del encargo: lo que el coordinador llamó a este miembro.
///
/// No es un identificador y no se usa como tal: es la frase que se lee al lado
/// del nombre («Vega · persistencia»). Conserva mayúsculas, acentos y espacios
/// —son palabras, no una dirección—, se recorta para que quepa en un título y
/// se descarta si no queda nada que leer (lote 226).
pub fn requested_label(raw: &str) -> Option<String> {
    let words: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let label: String = words.chars().take(40).collect();
    let label = label.trim_end().to_string();
    (!label.is_empty()).then_some(label)
}

/// El título que leen las personas y el propio coordinador: el nombre y, cuando
/// el encargo tiene etiqueta, la etiqueta al lado — «Vega · persistencia».
pub fn member_title(name: &str, label: Option<&str>) -> String {
    let name = display_name(name);
    match label.map(str::trim).filter(|label| !label.is_empty()) {
        Some(label) => format!("{name} · {label}"),
        None => name,
    }
}

/// The name the coordinator asked for, when it is usable: trimmed, lowercased,
/// and only letters/digits/hyphens. A name with spaces or punctuation would
/// become a second identifier everywhere it travels.
pub fn requested_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .flat_map(char::to_lowercase)
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let cleaned: String = cleaned.chars().take(24).collect();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// La etiqueta del encargo escrita en `<sidecar_dir>/<session_id>/agent.json`.
pub fn read_label(sidecar_dir: &Path, session_id: &str) -> Option<String> {
    if session_id.is_empty() || session_id.contains(['/', '\\', '.']) {
        return None;
    }
    let raw = std::fs::read_to_string(sidecar_dir.join(session_id).join("agent.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value
        .get("label")
        .and_then(|label| label.as_str())
        .and_then(requested_label)
}

/// La etiqueta que este miembro lleva para siempre: la que ya tenía escrita
/// (un reanudado conserva la suya), o la que propone el coordinador ahora.
pub fn assign_label(
    sidecar_dir: &Path,
    session_id: &str,
    requested: Option<&str>,
) -> Option<String> {
    read_label(sidecar_dir, session_id).or_else(|| requested.and_then(requested_label))
}

/// The name already written in `<sidecar_dir>/<session_id>/agent.json`, as the
/// identifier it is: a hand-edited capital must not make it a second name.
pub fn read_name(sidecar_dir: &Path, session_id: &str) -> Option<String> {
    if session_id.is_empty() || session_id.contains(['/', '\\', '.']) {
        return None;
    }
    let raw = std::fs::read_to_string(sidecar_dir.join(session_id).join("agent.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value
        .get("name")
        .and_then(|name| name.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_lowercase)
}

/// The name this agent is to be born with, and the one it keeps for life.
///
/// A resumed agent already has one on disk; otherwise it is drawn from the
/// list. The coordinator's proposal is NOT a name: it is the label of the job
/// (see [`requested_label`]), because a team of «trabajador-a, trabajador-b,
/// trabajador-c» is a team nobody can tell apart, and because a name is also an
/// address that tools and panels compare (lote 226). `in_use` covers the names
/// of agents alive right now, so two members of the same team are never handed
/// the same one.
pub fn assign_name(
    sidecar_dir: &Path,
    session_id: &str,
    _requested: Option<&str>,
    in_use: impl Fn(&str) -> bool,
) -> String {
    if let Some(existing) = read_name(sidecar_dir, session_id) {
        return existing;
    }
    // Two spellings of one name are one agent: the identifier (`vega`) and the
    // form the screen shows (`Vega`). Both are asked about, so a set that
    // forgot to normalise cannot hand out a twin.
    let taken = |candidate: &str| in_use(candidate) || in_use(&display_name(candidate));
    pick_name(taken)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_sidecar(dir: &Path, id: &str, name: &str) {
        let member = dir.join(id);
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            member.join("agent.json"),
            serde_json::json!({ "name": name }).to_string(),
        )
        .unwrap();
    }

    /// The list is what a person reads dozens of times a day: real words,
    /// short, and no two the same.
    #[test]
    fn the_list_is_real_short_star_names() {
        let names: Vec<&str> = names().collect();
        assert!(
            names.len() >= 100,
            "the pool must carry ~100 names, got {}",
            names.len()
        );
        let mut seen = std::collections::HashSet::new();
        for name in &names {
            assert!(seen.insert(*name), "«{name}» appears twice in the list");
            assert!(
                name.chars().all(|ch| ch.is_ascii_alphabetic()),
                "«{name}» must be plain lowercase letters: it travels as an id"
            );
            assert!(
                name.len() <= 9,
                "«{name}» is too long to read in a panel title"
            );
        }
        // The four-letter word generator this replaced.
        for gibberish in ["qoph", "ylem", "esne", "umph", "zepr", "dosk"] {
            assert!(
                !names.contains(&gibberish),
                "«{gibberish}» is not a name anybody can remember"
            );
        }
        // Rude words, numbered twins and `null` are still out.
        for banned in ["zit", "narc", "cuss", "null"] {
            assert!(!names.contains(&banned), "«{banned}» must not be offered");
        }
    }

    /// Somebody glancing at three panels must be able to tell them apart.
    #[test]
    fn two_picks_are_not_always_the_same_name() {
        let picks: std::collections::HashSet<String> =
            (0..200).map(|_| pick_name(|_| false)).collect();
        assert!(
            picks.len() > 1,
            "the name is drawn at random, not always the first of the list"
        );
    }

    /// La decisión del dueño (lote 226): el nombre es SIEMPRE una estrella del
    /// fichero. Lo que proponga el coordinador —«trabajador-a», «explorer»— es
    /// la etiqueta del encargo, y se enseña al lado del nombre.
    #[test]
    fn a_proposed_name_becomes_the_label_and_never_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let name = assign_name(dir.path(), "member-l", Some("trabajador-a"), |_| false);
        assert!(
            names().any(|star| star == name),
            "«{name}» is not a star from the list: the coordinator's word is a label"
        );
    }

    /// La etiqueta es para leerla: conserva mayúsculas y espacios, se recorta y
    /// nunca queda vacía por un nombre que sólo tenía basura.
    #[test]
    fn the_label_is_the_coordinators_words_kept_readable() {
        assert_eq!(
            requested_label("  Trabajador-a ").as_deref(),
            Some("Trabajador-a")
        );
        assert_eq!(
            requested_label("persistencia del índice").as_deref(),
            Some("persistencia del índice"),
            "a label is prose, not an identifier: spaces stay"
        );
        assert_eq!(
            requested_label("  ").as_deref(),
            None,
            "an empty proposal is no label at all"
        );
        assert_eq!(
            requested_label("\u{7}").as_deref(),
            None,
            "control characters are not words"
        );
    }

    /// El título que leen las personas y el coordinador: «Vega · persistencia».
    #[test]
    fn the_title_pairs_the_star_with_the_label() {
        assert_eq!(member_title("vega", Some("persistencia")), "Vega · persistencia");
        assert_eq!(member_title("vega", None), "Vega");
        assert_eq!(member_title("vega", Some("   ")), "Vega");
    }

    /// La etiqueta viaja en el `agent.json` y se lee al reabrir la sesión; un
    /// reanudado conserva la suya aunque el encargo nuevo proponga otra.
    #[test]
    fn the_label_survives_a_reload_and_a_resume_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let member = dir.path().join("member-x");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            member.join("agent.json"),
            serde_json::json!({ "name": "vega", "label": "  persistencia  " }).to_string(),
        )
        .unwrap();
        assert_eq!(
            read_label(dir.path(), "member-x").as_deref(),
            Some("persistencia")
        );
        assert_eq!(
            assign_label(dir.path(), "member-x", Some("otra cosa")).as_deref(),
            Some("persistencia"),
            "the label a member was born with is its own"
        );
        assert_eq!(
            assign_label(dir.path(), "member-new", Some("correo")).as_deref(),
            Some("correo")
        );
        assert_eq!(assign_label(dir.path(), "member-new", None), None);
    }

    /// Born without a proposal, the name is picked and written down; asking
    /// again after a restart reads the same one back.
    #[test]
    fn a_member_gets_a_name_that_survives_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let assigned = assign_name(dir.path(), "member-1", None, |_| false);
        assert!(!assigned.is_empty());
        write_sidecar(dir.path(), "member-1", &assigned);

        assert_eq!(
            assign_name(dir.path(), "member-1", None, |_| false),
            assigned,
            "the sidecar is the source of truth after a reload"
        );
    }

    /// Members of one team are told apart.
    #[test]
    fn a_live_name_is_not_handed_out_twice() {
        let dir = tempfile::tempdir().unwrap();
        let first = assign_name(dir.path(), "member-a", None, |_| false);
        let second = assign_name(dir.path(), "member-b", None, |name| name == first);
        assert_ne!(first, second);
    }

    /// El coordinador puede proponer la misma etiqueta dos veces («explorer»
    /// para dos exploradores) sin que nadie tenga que desambiguar un nombre: la
    /// etiqueta no es una dirección, el nombre es la estrella (lote 226).
    #[test]
    fn a_label_repeated_by_the_coordinator_is_not_a_collision() {
        let dir = tempfile::tempdir().unwrap();
        let first = assign_name(dir.path(), "member-c", Some("explorer"), |_| false);
        let second = assign_name(dir.path(), "member-d", Some("explorer"), |name| {
            name == first
        });
        assert_ne!(first, second, "two members never share the star name");
        assert!(names().any(|star| star == first) && names().any(|star| star == second));
    }

    /// `null` reads as "no value" wherever a name travels as JSON.
    #[test]
    fn the_list_does_not_offer_null() {
        assert!(!names().any(|name| name == "null"));
    }

    /// Only the names nobody answers to are drawn from.
    #[test]
    fn a_pick_skips_every_name_already_in_use() {
        let all: Vec<&str> = names().collect();
        let free = all[all.len() - 1];
        for _ in 0..20 {
            assert_eq!(
                pick_name(|name| name != free),
                free,
                "the one free name is the only one that can be handed out"
            );
        }
    }

    /// Every name in use: the same list starts again with a number, the way
    /// Codex names its second Hypatia, and never a nameless agent.
    #[test]
    fn an_exhausted_list_starts_again_with_a_number() {
        let all: Vec<&str> = names().collect();
        let numbered = pick_name(|name| !name.ends_with("-2"));
        assert!(
            numbered.ends_with("-2"),
            "«{numbered}» should be a second round name"
        );
        let base = numbered.trim_end_matches("-2");
        assert!(all.contains(&base), "«{base}» must be one of the names");

        let third = pick_name(|name| !name.ends_with("-3"));
        assert!(
            third.ends_with("-3"),
            "with the second round taken too, the third round is drawn"
        );
    }

    /// A sidecar from an older version keeps its name even though the list no
    /// longer carries it: the name a member was born with is its own.
    #[test]
    fn an_old_name_survives_even_when_the_list_dropped_it() {
        let dir = tempfile::tempdir().unwrap();
        write_sidecar(dir.path(), "member-old", "qoph");
        assert_eq!(
            assign_name(dir.path(), "member-old", Some("vega"), |_| false),
            "qoph"
        );
    }

    /// Names travel as identifiers, so a capital letter must not make a name
    /// look free, and the stored spelling is always the lowercase one.
    #[test]
    fn a_name_is_compared_without_caring_about_case() {
        let dir = tempfile::tempdir().unwrap();
        let all: Vec<&str> = names().collect();
        let capitalised = all[0];
        let free = all[1];
        // Every name taken but one, and the other is on screen with a capital:
        // that spelling is what is in use, and the two are one agent.
        let picked = assign_name(dir.path(), "member-g", None, |name| {
            name != capitalised && name != free && name != display_name(free)
        });
        assert_eq!(
            picked, free,
            "«{capitalised}» is on screen as «{}», so it is not free",
            display_name(capitalised)
        );
        write_sidecar(dir.path(), "member-f", "Vega");
        assert_eq!(
            read_name(dir.path(), "member-f").as_deref(),
            Some("vega"),
            "read back as the identifier it is"
        );
    }

    /// On screen the name reads like a name; the identifier stays lowercase.
    #[test]
    fn the_displayed_name_starts_with_a_capital() {
        assert_eq!(display_name("vega"), "Vega");
        assert_eq!(display_name("vega-2"), "Vega-2");
        assert_eq!(display_name("explorer"), "Explorer");
        assert_eq!(display_name(""), "");
    }
}
