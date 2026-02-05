use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;
use ignore::gitignore::GitignoreBuilder;

/// Workspace context for the agent
#[derive(Clone, Debug)]
pub struct WorkspaceContext {
    pub root_path: PathBuf,
    pub files: HashMap<String, FileInfo>,
    pub gitignore: Option<ignore::gitignore::Gitignore>,
}

/// Information about a file in the workspace
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileInfo {
    pub path: String,
    pub content_hash: String,
    pub size_bytes: u64,
    pub language: Option<String>,
    pub is_binary: bool,
}

/// File content with metadata
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    pub content: String,
    pub language: Option<String>,
    pub line_count: usize,
}

impl WorkspaceContext {
    /// Create a new workspace context from a root path
    pub fn new(root_path: impl AsRef<Path>) -> anyhow::Result<Self> {
        let root_path = root_path.as_ref().canonicalize()?;
        
        // Try to load .gitignore
        let gitignore_path = root_path.join(".gitignore");
        let gitignore = if gitignore_path.exists() {
            let mut builder = GitignoreBuilder::new(&root_path);
            builder.add(&gitignore_path);
            builder.build().ok()
        } else {
            None
        };
        
        let mut context = Self {
            root_path,
            files: HashMap::new(),
            gitignore,
        };
        
        context.scan_workspace()?;
        
        Ok(context)
    }
    
    /// Scan the workspace for files
    fn scan_workspace(&mut self) -> anyhow::Result<()> {
        for entry in WalkDir::new(&self.root_path)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let path = entry.path();
            
            // Check gitignore
            if let Some(ref gitignore) = self.gitignore {
                if gitignore.matched(path, false).is_ignore() {
                    continue;
                }
            }
            
            // Skip common ignored directories
            if self.should_skip_path(path) {
                continue;
            }
            
            let relative_path = path.strip_prefix(&self.root_path)?;
            let path_str = relative_path.to_string_lossy().to_string();
            
            let metadata = entry.metadata()?;
            let language = detect_language(path);
            
            let file_info = FileInfo {
                path: path_str.clone(),
                content_hash: String::new(), // Would compute actual hash
                size_bytes: metadata.len(),
                language,
                is_binary: is_binary_file(path)?,
            };
            
            self.files.insert(path_str, file_info);
        }
        
        Ok(())
    }
    
    fn should_skip_path(&self, path: &Path) -> bool {
        let skip_dirs = ["node_modules", "target", ".git", "__pycache__", ".venv"];
        
        path.components().any(|comp| {
            if let Some(name) = comp.as_os_str().to_str() {
                skip_dirs.contains(&name)
            } else {
                false
            }
        })
    }
    
    /// Get a file's content
    pub async fn read_file(&self, path: &str) -> anyhow::Result<FileContent> {
        let full_path = self.root_path.join(path);
        let content = tokio::fs::read_to_string(&full_path).await?;
        let language = detect_language(&full_path);
        let line_count = content.lines().count();
        
        Ok(FileContent {
            path: path.to_string(),
            content,
            language,
            line_count,
        })
    }
    
    /// Search for files by pattern
    pub fn search_files(&self, pattern: &str) -> Vec<&FileInfo> {
        let pattern_lower = pattern.to_lowercase();
        self.files
            .values()
            .filter(|f| f.path.to_lowercase().contains(&pattern_lower))
            .collect()
    }
    
    /// Get files of a specific language
    pub fn files_by_language(&self, language: &str) -> Vec<&FileInfo> {
        self.files
            .values()
            .filter(|f| f.language.as_ref().map(|l| l == language).unwrap_or(false))
            .collect()
    }
    
    /// Get the file count
    pub fn file_count(&self) -> usize {
        self.files.len()
    }
    
    /// Get total size of all files
    pub fn total_size(&self) -> u64 {
        self.files.values().map(|f| f.size_bytes).sum()
    }
}

/// Detect the programming language of a file
fn detect_language(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?;
    
    match extension {
        "rs" => Some("rust".into()),
        "js" | "jsx" => Some("javascript".into()),
        "ts" | "tsx" => Some("typescript".into()),
        "py" => Some("python".into()),
        "go" => Some("go".into()),
        "java" => Some("java".into()),
        "cpp" | "cc" | "cxx" | "hpp" => Some("cpp".into()),
        "c" | "h" => Some("c".into()),
        "rb" => Some("ruby".into()),
        "php" => Some("php".into()),
        "swift" => Some("swift".into()),
        "kt" => Some("kotlin".into()),
        "scala" => Some("scala".into()),
        "md" | "markdown" => Some("markdown".into()),
        "json" => Some("json".into()),
        "yaml" | "yml" => Some("yaml".into()),
        "toml" => Some("toml".into()),
        "html" => Some("html".into()),
        "css" => Some("css".into()),
        "sql" => Some("sql".into()),
        "sh" | "bash" => Some("shell".into()),
        _ => None,
    }
}

/// Check if a file is binary
fn is_binary_file(path: &Path) -> anyhow::Result<bool> {
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    
    let file = File::open(path)?;
    let reader = BufReader::new(file);
    
    // Check first 8KB for null bytes
    for line in reader.lines().take(100) {
        if let Ok(line) = line {
            if line.contains('\0') {
                return Ok(true);
            }
        }
    }
    
    Ok(false)
}

/// Build context for an LLM prompt
pub fn build_prompt_context(files: &[FileContent], max_tokens: usize) -> String {
    let mut context = String::new();
    let mut current_tokens = 0usize;
    
    // Rough estimate: 4 chars per token
    const CHARS_PER_TOKEN: usize = 4;
    let max_chars = max_tokens * CHARS_PER_TOKEN;
    
    for file in files {
        let file_header = format!("// File: {}\n", file.path);
        let file_content = format!("{}\n\n", file.content);
        
        let file_text = format!("{}{}", file_header, file_content);
        let file_chars = file_text.len();
        
        if current_tokens + file_chars > max_chars {
            // Add truncation notice
            context.push_str(&format!(
                "\n// ... {} more files omitted for context limit\n",
                files.len() - context.matches("// File:").count()
            ));
            break;
        }
        
        context.push_str(&file_text);
        current_tokens += file_chars;
    }
    
    context
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_detect_language() {
        assert_eq!(detect_language(Path::new("test.rs")), Some("rust".into()));
        assert_eq!(detect_language(Path::new("test.js")), Some("javascript".into()));
        assert_eq!(detect_language(Path::new("test.ts")), Some("typescript".into()));
        assert_eq!(detect_language(Path::new("test.py")), Some("python".into()));
        assert_eq!(detect_language(Path::new("test.unknown")), None);
    }

    #[test]
    fn test_build_prompt_context() {
        let files = vec![
            FileContent {
                path: "test.rs".into(),
                content: "fn main() {}".into(),
                language: Some("rust".into()),
                line_count: 1,
            },
        ];
        
        let context = build_prompt_context(&files, 1000);
        assert!(context.contains("// File: test.rs"));
        assert!(context.contains("fn main()"));
    }
}
