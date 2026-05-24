pub fn find_client_config_path() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut dir: &std::path::Path = &cwd;
    loop {
        let candidate = dir.join("blazer-client.toml");
        if candidate.exists() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    let global = dirs::home_dir()?.join(".blazer").join("client.toml");
    if global.exists() {
        Some(global)
    } else {
        None
    }
}

pub fn find_server_config_path() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut dir: &std::path::Path = &cwd;
    loop {
        let candidate = dir.join("blazer-server.toml");
        if candidate.exists() {
            return Some(candidate);
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => break,
        }
    }
    let global = dirs::home_dir()?.join(".blazer").join("config.toml");
    if global.exists() {
        Some(global)
    } else {
        None
    }
}
