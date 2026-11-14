//! One name per sub-agent, chosen at birth in the core.
//!
//! The TUI used to invent the name when it opened a panel, so the same agent
//! answered to three different handles: the TUI's made-up name, the
//! coordinator's «a, b, c», and its uuid. The name now belongs to the agent:
//! the coordinator may propose one, otherwise it is picked from this list and
//! persisted in the agent's `agent.json`, which is what every surface reads —
//! and what a reopened session reads back.

use std::path::Path;

/// Short, pronounceable names. Kept free of words that read as insults or
/// body parts in English (`zit`, `narc`, `cuss`) and of the numbered
/// duplicates an earlier list carried (`jib2`, `woad2`, `zarf2`): a name is
/// how a person tells one agent from another, not a serial number.
static NAMES: &[&str] = &[
    "zepr", "paco", "mira", "fenn", "lox", "dara", "quip", "nova", "rex", "blix", "ash", "wren",
    "finn", "jade", "oryx", "teal", "vex", "yara", "zola", "axel", "bram", "cara", "dex", "echo",
    "flux", "gale", "hiro", "ilex", "juno", "koda", "luna", "mox", "nori", "onyx", "pike", "quin",
    "rook", "sage", "tora", "ursa", "vale", "wax", "xeno", "yogi", "zinc", "aero", "bolt", "cleo",
    "dusk", "earl", "faro", "gust", "haze", "iris", "jolt", "kelp", "lark", "meld", "nix", "opal",
    "pyre", "quark", "rift", "skip", "tarn", "umb", "volt", "wasp", "xi", "yarrow", "zest", "alph",
    "brisk", "cove", "dale", "eddy", "fray", "glow", "helm", "inca", "jib", "knot", "lisp", "mast",
    "nest", "orb", "pell", "ream", "silt", "tuft", "wick", "yew", "zeal", "apex", "burr", "crag",
    "dosk", "eel", "fizz", "grit", "hilt", "imp", "jest", "keel", "lime", "molt", "ode",
    "pith", "quell", "rand", "scud", "tern", "ulm", "vane", "whim", "yarn", "zag", "abr", "blip",
    "clad", "dote", "emit", "fob", "gybe", "hulk", "ire", "jag", "knap", "laud", "mote", "nap",
    "oka", "pew", "quay", "rind", "swab", "tamp", "updo", "vow", "woad", "yore", "alb", "brig",
    "dole", "eft", "froe", "gab", "hob", "ilk", "kith", "laze", "mewl", "oast", "pall", "quaff",
    "rasp", "scut", "trod", "umph", "veld", "waft", "yawl", "abut", "bole", "chit", "dint", "erst",
    "firn", "gorp", "hent", "inia", "jape", "kame", "lave", "merk", "nobs", "ogee", "pard", "qoph",
    "rime", "sard", "tace", "umbo", "viga", "ylem", "alod", "burl", "czar", "deys", "esne", "fado",
    "gair",
];

/// A short name for `member_id`, skipping every name `in_use` already holds.
///
/// The starting point comes from the member's own id, so it does not depend on
/// the clock or the platform; from there the first free name is taken. Only
/// with every name in use is one repeated.
pub fn pick_name(member_id: &str, in_use: impl Fn(&str) -> bool) -> &'static str {
    // FNV-1a: tiny, and the same on every platform and compiler version.
    let hash = member_id
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    let start = (hash % NAMES.len() as u64) as usize;
    (0..NAMES.len())
        .map(|step| NAMES[(start + step) % NAMES.len()])
        .find(|name| !in_use(name))
        .unwrap_or(NAMES[start])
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

/// The name already written in `<sidecar_dir>/<session_id>/agent.json`.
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
        .map(str::to_string)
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
    if let Some(name) = requested.and_then(requested_name) {
        // Two live members answering to one name make every tool that takes a
        // name refuse it as ambiguous; the second gets a number instead.
        if !in_use(&name) {
            return name;
        }
        return (2..)
            .map(|n| format!("{name}-{n}"))
            .find(|candidate| !in_use(candidate))
            .expect("an unbounded range always yields a free name");
    }
    pick_name(session_id, in_use).to_string()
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

    /// The list is what a person reads dozens of times a day: no rude words
    /// and no numbered twins.
    #[test]
    fn the_list_carries_no_insults_or_numbered_duplicates() {
        for banned in ["zit", "narc", "cuss", "jib2", "woad2", "zarf2"] {
            assert!(
                !NAMES.contains(&banned),
                "«{banned}» must not be offered as a name"
            );
        }
        let mut seen = std::collections::HashSet::new();
        for name in NAMES {
            assert!(seen.insert(*name), "«{name}» appears twice in the list");
        }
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
        assert!(!NAMES.contains(&"null"));
    }
}
