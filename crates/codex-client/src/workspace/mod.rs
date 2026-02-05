// Workspace file indexer for @ mentions (skeleton)
#![allow(dead_code)]

use anyhow::Result;
use std::path::PathBuf;
use walkdir::WalkDir;

#[derive(Clone, Debug)]
pub struct IndexedFile {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub name: String,
    pub extension: Option<String>,
    pub size: u64,
}

pub struct FileIndexer {
    workspace: PathBuf,
    files: Vec<IndexedFile>,
}

impl FileIndexer {
    pub async fn build(workspace: PathBuf) -> Result<Self> {
        let mut files = Vec::new();
        
        for entry in WalkDir::new(&workspace)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                // Skip hidden files and common ignore patterns
                let name = e.file_name().to_string_lossy();
                !name.starts_with('.') && 
                name != "node_modules" && 
                name != "target" &&
                name != "dist"
            })
        {
            let entry = entry?;
            if entry.file_type().is_file() {
                let path = entry.path().to_path_buf();
                let relative = path.strip_prefix(&workspace)?.to_path_buf();
                
                files.push(IndexedFile {
                    path: path.clone(),
                    relative_path: relative.clone(),
                    name: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string(),
                    extension: path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_string()),
                    size: entry.metadata()?.len(),
                });
            }
        }
        
        Ok(Self { workspace, files })
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<IndexedFile> {
        if query.is_empty() {
            return self.files.iter().take(limit).cloned().collect();
        }
        
        let query_lower = query.to_lowercase();
        let mut results: Vec<(f32, IndexedFile)> = self
            .files
            .iter()
            .filter_map(|file| {
                let score = self.fuzzy_score(
                    &file.relative_path.display().to_string(),
                    &query_lower,
                );
                if score > 0.0 {
                    Some((score, file.clone()))
                } else {
                    None
                }
            })
            .collect();
        
        results.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        results.into_iter().take(limit).map(|(_, f)| f).collect()
    }

    fn fuzzy_score(&self, text: &str, query: &str) -> f32 {
        let text_lower = text.to_lowercase();
        
        if text_lower.contains(query) {
            let mut score = 1.0;
            
            // Bonus if starts with query
            if text_lower.starts_with(query) {
                score *= 2.0;
            }
            
            // Bonus if it's the filename (not full path)
            if let Some(name) = text.split('/').last() {
                if name.to_lowercase().contains(query) {
                    score *= 1.5;
                }
            }
            
            // Penalize longer paths
            score /= (text.len() as f32).sqrt();
            
            score
        } else {
            0.0
        }
    }
}
