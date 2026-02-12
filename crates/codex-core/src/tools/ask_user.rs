use serde_json::Value;

/// Ask the user a question and get their response
/// This tool allows the LLM to ask questions without breaking its chain of thought
pub async fn ask_user(args: &Value) -> anyhow::Result<String> {
    let question = args.get("question")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'question' argument"))?;
    
    let options = args.get("options")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>());
    
    let allow_freeform = args.get("allow_freeform")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    
    // TODO: Send question to user interface (TUI, web, etc.)
    // The UI will display the question and options, then return the answer
    // For now, we return a placeholder that will be handled by the UI layer
    
    let mut message = format!("ASK_USER: {}", question);
    
    if let Some(opts) = &options {
        if !opts.is_empty() {
            message.push_str(&format!(" (Options: {:?})", opts));
        }
    }
    
    if allow_freeform {
        message.push_str(" [Freeform input allowed]");
    }
    
    Ok(message)
}