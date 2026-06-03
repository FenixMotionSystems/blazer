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
    let global_dir = dirs::home_dir()?.join(".blazer");
    let global = global_dir.join("client.toml");
    if !global.exists() {
        let _ = std::fs::create_dir_all(&global_dir);
        let default_config = r#"[connection]
mode = "direct"
provider = "custom"
base_url = "http://localhost:11434/v1"
model = "llama3"

[ui]
theme = "default"
mouse = true
max_scroll_lines = 1000
thinking_expanded = false

[modes]
default = "chat"
available = ["chat", "ask", "edit", "auto", "plan"]

[workspace]
max_context_tokens = 16384
index_hidden_files = false
index_node_modules = false
index_target = false
mention_limit = 10

[tools]
bash_timeout = 30

[sessions]
autosave_interval = 30
max_per_workspace = 50
"#;
        let _ = std::fs::write(&global, default_config);
    }
    Some(global)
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
