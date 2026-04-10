use std::path::{Path, PathBuf};

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

pub fn load_dotenv_for_path(anchor: Option<&Path>) {
    let mut candidates = Vec::new();

    if let Some(dir) = anchor {
        candidates.push(dir.join(".env.local"));
        candidates.push(dir.join(".env"));
    }

    if let Some(home) = home_dir() {
        candidates.push(home.join(".blazer").join("codex.env"));
    }

    for candidate in candidates {
        if candidate.is_file() {
            let _ = dotenvy::from_path(&candidate);
        }
    }
}

pub fn expand_env_placeholders(input: &str) -> String {
    let mut rendered = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(open_rel) = input[cursor..].find("${") {
        let open = cursor + open_rel;
        rendered.push_str(&input[cursor..open]);

        let expr_start = open + 2;
        let Some(close_rel) = input[expr_start..].find('}') else {
            rendered.push_str(&input[open..]);
            return rendered;
        };

        let close = expr_start + close_rel;
        let expression = &input[expr_start..close];
        let (name, fallback) = expression
            .split_once(":-")
            .map(|(key, default)| (key.trim(), Some(default)))
            .unwrap_or((expression.trim(), None));

        let value = std::env::var(name)
            .ok()
            .filter(|current| !current.trim().is_empty())
            .or_else(|| fallback.map(ToString::to_string))
            .unwrap_or_default();

        rendered.push_str(&value);
        cursor = close + 1;
    }

    rendered.push_str(&input[cursor..]);
    rendered
}
