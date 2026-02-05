use serde_json::Value;
use std::path::Path;
use tokio::fs;

/// Read a file's contents
pub async fn read_file(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'path' argument"))?;

    let content = fs::read_to_string(path).await?;
    Ok(content)
}

/// Write content to a file
pub async fn write_file(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'path' argument"))?;
    
    let content = args.get("content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'content' argument"))?;
    
    let create_dirs = args.get("create_dirs")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    
    if create_dirs {
        if let Some(parent) = Path::new(path).parent() {
            fs::create_dir_all(parent).await?;
        }
    }
    
    fs::write(path, content).await?;
    Ok(format!("File written: {}", path))
}

/// Edit a file with precise changes
pub async fn edit_file(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("Missing 'path' argument"))?;
    
    let edits = args.get("edits")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow::anyhow!("Missing 'edits' argument"))?;
    
    let content = fs::read_to_string(path).await?;
    let lines: Vec<&str> = content.lines().collect();
    let mut new_lines = lines.clone();
    
    // Apply edits in reverse order to preserve line numbers
    for edit in edits.iter().rev() {
        let start_line = edit.get("start_line")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| anyhow::anyhow!("Missing 'start_line'"))? as usize;
        
        let end_line = edit.get("end_line")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| anyhow::anyhow!("Missing 'end_line'"))? as usize;
        
        let new_content = edit.get("new_content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Missing 'new_content'"))?;
        
        // Remove old lines
        new_lines.drain(start_line..=end_line);
        // Insert new content
        let new_content_lines: Vec<&str> = new_content.lines().collect();
        for (i, line) in new_content_lines.iter().enumerate() {
            new_lines.insert(start_line + i, line);
        }
    }
    
    let new_content = new_lines.join("\n");
    fs::write(path, new_content).await?;
    
    Ok(format!("File edited: {}", path))
}
