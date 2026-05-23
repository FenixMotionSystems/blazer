pub fn is_image_path(path: &str) -> bool {
    matches!(
        path.rsplit('.')
            .next()
            .unwrap_or("")
            .to_lowercase()
            .as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif"
    )
}

/// Encode image bytes as base64 data URLs for server upload.
pub fn images_to_data_urls_sync(items: &[(&str, &[u8])]) -> Vec<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    items
        .iter()
        .map(|(path, bytes)| {
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image.png");
            let mime = match name
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_lowercase()
                .as_str()
            {
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "gif" => "image/gif",
                _ => "image/png",
            };
            let encoded = STANDARD.encode(bytes);
            format!("data:{};name={};base64,{}", mime, name, encoded)
        })
        .collect()
}

/// Read image files from disk and return them as base64 data URLs.
pub async fn pending_images_to_data_urls(
    images: &[blazer_common::llm::ImageAttachment],
) -> Vec<String> {
    let mut result = Vec::with_capacity(images.len());
    for img in images {
        match tokio::fs::read(&img.path).await {
            Ok(bytes) => {
                let path_ref: &str = &img.path;
                let items: Vec<(&str, &[u8])> = vec![(path_ref, &bytes)];
                let mut urls = images_to_data_urls_sync(&items);
                result.append(&mut urls);
            }
            Err(_) => continue,
        }
    }
    result
}
