pub mod docx;
pub mod export;
pub mod pdf;
pub mod pdf_chunks;
#[cfg(test)]
pub(crate) mod test_support;
pub mod xlsx;

/// Outcome of converting a document to text.
#[derive(Debug, PartialEq)]
pub enum ConvertOutcome {
    Text(String),
    NeedsOcr,
    Unsupported,
}

/// Extract the lowercased file extension (without the dot) from a filename.
fn ext_of(filename: &str) -> String {
    std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase()
}

/// Convert document bytes to Markdown/text by extension sniff on `filename`.
pub fn convert(bytes: &[u8], filename: &str) -> ConvertOutcome {
    let ext = ext_of(filename);
    match ext.as_str() {
        "md" | "txt" | "markdown" => {
            ConvertOutcome::Text(String::from_utf8_lossy(bytes).into_owned())
        }
        "csv" => match csv_to_markdown_table(bytes) {
            Ok(table) => ConvertOutcome::Text(table),
            Err(_) => ConvertOutcome::Text(String::from_utf8_lossy(bytes).into_owned()),
        },
        "xlsx" | "xls" | "ods" => match xlsx::xlsx_to_markdown(bytes) {
            Ok(md) => ConvertOutcome::Text(md),
            Err(_) => ConvertOutcome::Unsupported,
        },
        "docx" => match docx::docx_to_markdown(bytes) {
            Ok(md) => ConvertOutcome::Text(md),
            Err(_) => ConvertOutcome::Unsupported,
        },
        "pdf" => pdf::pdf_to_text(bytes),
        _ => ConvertOutcome::Unsupported,
    }
}

/// Convert CSV bytes to a Markdown table (first row = header).
fn csv_to_markdown_table(bytes: &[u8]) -> anyhow::Result<String> {
    let mut reader = csv::Reader::from_reader(bytes);
    let headers: Vec<String> = reader.headers()?.iter().map(|h| h.to_string()).collect();

    let mut rows: Vec<Vec<String>> = Vec::new();
    for result in reader.records() {
        let record = result?;
        rows.push(record.iter().map(|c| c.to_string()).collect());
    }

    let num_cols = headers.len();
    let mut out = String::new();

    // Header row
    out.push_str("| ");
    out.push_str(&headers.join(" | "));
    out.push_str(" |\n");

    // Separator
    out.push('|');
    for _ in 0..num_cols {
        out.push_str(" --- |");
    }
    out.push('\n');

    // Data rows
    for row in &rows {
        let mut padded = row.clone();
        while padded.len() < num_cols {
            padded.push(String::new());
        }
        out.push_str("| ");
        out.push_str(&padded.join(" | "));
        out.push_str(" |\n");
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md_and_txt_passthrough() {
        assert_eq!(
            convert(b"# Hi", "a.md"),
            ConvertOutcome::Text("# Hi".to_string())
        );
        assert_eq!(
            convert(b"hello", "b.txt"),
            ConvertOutcome::Text("hello".to_string())
        );
        assert_eq!(
            convert(b"# X", "c.markdown"),
            ConvertOutcome::Text("# X".to_string())
        );
    }

    #[test]
    fn csv_to_markdown_table() {
        let csv = b"a,b\n1,2";
        let result = convert(csv, "x.csv");
        match result {
            ConvertOutcome::Text(md) => {
                assert!(md.contains("| a | b |"), "header row: {md}");
                assert!(md.contains("| --- | --- |"), "separator: {md}");
                assert!(md.contains("| 1 | 2 |"), "data row: {md}");
            }
            other => panic!("expected Text, got {:?}", other),
        }
    }

    #[test]
    fn unknown_ext_is_unsupported() {
        assert_eq!(convert(b"data", "file.xyz"), ConvertOutcome::Unsupported);
        assert_eq!(convert(b"data", "noext"), ConvertOutcome::Unsupported);
    }
}
