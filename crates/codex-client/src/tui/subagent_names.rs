static NAMES: &[&str] = &[
    "zepr", "paco", "mira", "fenn", "lox", "dara", "quip", "nova", "rex", "blix",
    "ash", "wren", "finn", "jade", "oryx", "teal", "vex", "yara", "zola", "axel",
    "bram", "cara", "dex", "echo", "flux", "gale", "hiro", "ilex", "juno", "koda",
    "luna", "mox", "nori", "onyx", "pike", "quin", "rook", "sage", "tora", "ursa",
    "vale", "wax", "xeno", "yogi", "zinc", "aero", "bolt", "cleo", "dusk", "earl",
    "faro", "gust", "haze", "iris", "jolt", "kelp", "lark", "meld", "nix", "opal",
    "pyre", "quark", "rift", "skip", "tarn", "umb", "volt", "wasp", "xi", "yarrow",
    "zest", "alph", "brisk", "cove", "dale", "eddy", "fray", "glow", "helm", "inca",
    "jib", "knot", "lisp", "mast", "nest", "orb", "pell", "ream", "silt", "tuft",
    "wick", "yew", "zeal", "apex", "burr", "crag", "dosk", "eel", "fizz", "grit",
    "hilt", "imp", "jest", "keel", "lime", "molt", "null", "ode", "pith", "quell",
    "rand", "scud", "tern", "ulm", "vane", "whim", "yarn", "zag", "abr", "blip",
    "clad", "dote", "emit", "fob", "gybe", "hulk", "ire", "jag", "knap", "laud",
    "mote", "nap", "oka", "pew", "quay", "rind", "swab", "tamp", "updo", "vow",
    "woad", "yore", "zit", "alb", "brig", "cuss", "dole", "eft", "froe", "gab",
    "hob", "ilk", "jib2", "kith", "laze", "mewl", "narc", "oast", "pall", "quaff",
    "rasp", "scut", "trod", "umph", "veld", "waft", "yawl", "zarf", "abut", "bole",
    "chit", "dint", "erst", "firn", "gorp", "hent", "inia", "jape", "kame", "lave",
    "merk", "nobs", "ogee", "pard", "qoph", "rime", "sard", "tace", "umbo", "viga",
    "woad2", "ylem", "zarf2", "alod", "burl", "czar", "deys", "esne", "fado", "gair",
];

pub fn pick_name() -> &'static str {
    let idx = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(42)
        % NAMES.len();
    NAMES[idx]
}
