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
            free.get(random_index(free.len())).map(|name| (*name).to_string())
        })
        .expect("every round hands out every name once, so some round has a free one")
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
/// A resumed agent already has one on disk. Otherwise the coordinator's
/// proposal wins; with no proposal, the first free name is picked. `in_use`
/// covers the names of agents alive right now, so two members of the same
/// team are never handed the same one.
pub fn assign_name(
    sidecar_dir: &Path,
    session_id: &str,
    requested: Option<&str>,
    in_use: impl Fn(&str) -> bool,
) -> String {
    if let Some(existing) = read_name(sidecar_dir, session_id) {
        return existing;
    }
    // Two spellings of one name are one agent: the identifier (`vega`) and the
    // form the screen shows (`Vega`). Both are asked about, so a set that
    // forgot to normalise cannot hand out a twin.
    let taken = |candidate: &str| in_use(candidate) || in_use(&display_name(candidate));
    if let Some(name) = requested.and_then(requested_name) {
        // Two live members answering to one name make every tool that takes a
        // name refuse it as ambiguous; the second gets a number instead.
        if !taken(&name) {
            return name;
        }
        return (2..)
            .map(|n| format!("{name}-{n}"))
            .find(|candidate| !taken(candidate))
            .expect("an unbounded range always yields a free name");
    }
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
            assert!(
                seen.insert(*name),
                "«{name}» appears twice in the list"
            );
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

    /// A name from the coordinator wins over the list.
    #[test]
    fn the_coordinators_name_wins() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            assign_name(dir.path(), "member-2", Some("Mote"), |_| false),
            "mote"
        );
        assert_eq!(
            assign_name(dir.path(), "member-3", Some("  ojo  "), |_| false),
            "ojo"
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

    /// A coordinator that proposes the same name twice («explorer» for two
    /// explorers) must not leave two members answering to it: tools that take
    /// a name would then refuse it as ambiguous.
    #[test]
    fn a_proposed_name_already_in_use_gets_a_number() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            assign_name(dir.path(), "member-c", Some("explorer"), |name| name
                == "explorer"),
            "explorer-2"
        );
        assert_eq!(
            assign_name(dir.path(), "member-d", Some("explorer"), |name| {
                name == "explorer" || name == "explorer-2"
            }),
            "explorer-3"
        );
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
        assert_eq!(
            assign_name(dir.path(), "member-e", Some("VEGA"), |name| name == "vega"),
            "vega-2"
        );
        // The screen spells it with a capital; that spelling is taken too.
        assert_eq!(
            assign_name(dir.path(), "member-g", Some("vega"), |name| name == "Vega"),
            "vega-2"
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
