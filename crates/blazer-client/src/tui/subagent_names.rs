static NAMES: &[&str] = &[
    "zepr", "paco", "mira", "fenn", "lox", "dara", "quip", "nova", "rex", "blix", "ash", "wren",
    "finn", "jade", "oryx", "teal", "vex", "yara", "zola", "axel", "bram", "cara", "dex", "echo",
    "flux", "gale", "hiro", "ilex", "juno", "koda", "luna", "mox", "nori", "onyx", "pike", "quin",
    "rook", "sage", "tora", "ursa", "vale", "wax", "xeno", "yogi", "zinc", "aero", "bolt", "cleo",
    "dusk", "earl", "faro", "gust", "haze", "iris", "jolt", "kelp", "lark", "meld", "nix", "opal",
    "pyre", "quark", "rift", "skip", "tarn", "umb", "volt", "wasp", "xi", "yarrow", "zest", "alph",
    "brisk", "cove", "dale", "eddy", "fray", "glow", "helm", "inca", "jib", "knot", "lisp", "mast",
    "nest", "orb", "pell", "ream", "silt", "tuft", "wick", "yew", "zeal", "apex", "burr", "crag",
    "dosk", "eel", "fizz", "grit", "hilt", "imp", "jest", "keel", "lime", "molt", "null", "ode",
    "pith", "quell", "rand", "scud", "tern", "ulm", "vane", "whim", "yarn", "zag", "abr", "blip",
    "clad", "dote", "emit", "fob", "gybe", "hulk", "ire", "jag", "knap", "laud", "mote", "nap",
    "oka", "pew", "quay", "rind", "swab", "tamp", "updo", "vow", "woad", "yore", "zit", "alb",
    "brig", "cuss", "dole", "eft", "froe", "gab", "hob", "ilk", "jib2", "kith", "laze", "mewl",
    "narc", "oast", "pall", "quaff", "rasp", "scut", "trod", "umph", "veld", "waft", "yawl",
    "zarf", "abut", "bole", "chit", "dint", "erst", "firn", "gorp", "hent", "inia", "jape", "kame",
    "lave", "merk", "nobs", "ogee", "pard", "qoph", "rime", "sard", "tace", "umbo", "viga",
    "woad2", "ylem", "zarf2", "alod", "burl", "czar", "deys", "esne", "fado", "gair",
];

/// A short name for the panel of the member whose session is `member`, one that
/// no other panel on screen is using (`in_use`).
///
/// The starting point comes from the member's own id, so it does not depend on
/// the clock or on the platform; from there the first free name is taken. Only
/// with every name in use is one repeated.
pub fn pick_name(member: &str, in_use: impl Fn(&str) -> bool) -> &'static str {
    // FNV-1a: tiny, and the same on every platform and compiler version.
    let hash = member.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    let start = (hash % NAMES.len() as u64) as usize;
    (0..NAMES.len())
        .map(|step| NAMES[(start + step) % NAMES.len()])
        .find(|name| !in_use(name))
        .unwrap_or(NAMES[start])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Seen live 2026-11-13 on Windows: six panels, three called «hilt» and two
    /// «zepr». The name came from the clock's nanoseconds, the Windows clock
    /// ticks every 100 ns and the list has 200 names, so only two could ever
    /// come out. Members spawned together must be told apart.
    #[test]
    fn members_spawned_together_get_different_names() {
        let mut taken: HashSet<String> = HashSet::new();
        for member in 0..12 {
            let name = pick_name(&format!("sesion-{member}"), |name| taken.contains(name));
            assert!(taken.insert(name.to_string()), "«{name}» was handed out twice");
        }
    }

    /// The name hangs from the member, not from the moment: asking again for
    /// the same member gives the same one.
    #[test]
    fn a_member_keeps_its_name() {
        assert_eq!(
            pick_name("sesion-7", |_| false),
            pick_name("sesion-7", |_| false)
        );
    }

    /// With every name in use there is still a name to show.
    #[test]
    fn a_full_house_repeats_a_name_instead_of_failing() {
        let name = pick_name("sesion-201", |_| true);
        assert!(NAMES.contains(&name));
    }
}
