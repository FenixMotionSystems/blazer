use anyhow::anyhow;
use roxmltree::Document;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use zip::ZipArchive;

/// Convert docx bytes to Markdown. Ported from FenixPad office_converters/docx.rs.
pub fn docx_to_markdown(bytes: &[u8]) -> anyhow::Result<String> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;

    // 1. Load relationships to resolve hyperlinks
    let mut rels = HashMap::new();
    if let Ok(rels_content) = read_zip_entry(&mut archive, "word/_rels/document.xml.rels") {
        if let Ok(doc) = Document::parse(&rels_content) {
            for node in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
                if let (Some(id), Some(target)) = (node.attribute("Id"), node.attribute("Target")) {
                    rels.insert(id.to_string(), target.to_string());
                }
            }
        }
    }

    // 2. Read the main document content
    let doc_content = read_zip_entry(&mut archive, "word/document.xml")?;
    let doc = Document::parse(&doc_content)?;
    let body_node = doc
        .descendants()
        .find(|n| n.has_tag_name("body"))
        .ok_or_else(|| anyhow!("No <body> found in DOCX document.xml"))?;

    let mut md_out = String::new();

    for child in body_node.children() {
        if child.has_tag_name("p") {
            let mut prefix = String::new();
            let mut is_heading = false;

            if let Some(p_pr) = child.children().find(|n| n.has_tag_name("pPr")) {
                if let Some(p_style) = p_pr.children().find(|n| n.has_tag_name("pStyle")) {
                    if let Some(val) = p_style
                        .attributes()
                        .find(|a| a.name() == "val")
                        .map(|a| a.value())
                    {
                        if val.starts_with("Heading") {
                            is_heading = true;
                            if let Some(level_char) = val.chars().last() {
                                if let Some(level) = level_char.to_digit(10) {
                                    prefix = match level {
                                        1 => "# ",
                                        2 => "## ",
                                        3 => "### ",
                                        4 => "#### ",
                                        _ => "##### ",
                                    }
                                    .to_string();
                                }
                            }
                        }
                    }
                }
                if let Some(num_pr) = p_pr.children().find(|n| n.has_tag_name("numPr")) {
                    let level = num_pr
                        .children()
                        .find(|node| node.has_tag_name("ilvl"))
                        .and_then(|node| node.attributes().find(|attr| attr.name() == "val"))
                        .and_then(|attr| attr.value().parse::<usize>().ok())
                        .unwrap_or(0);
                    prefix = format!("{}- ", "    ".repeat(level));
                }
            }

            let mut p_text = String::new();
            let mut buf = String::new();
            let mut buf_bold = false;
            let mut buf_italic = false;

            for inline in child
                .children()
                .filter(|node| node.has_tag_name("r") || node.has_tag_name("hyperlink"))
            {
                if inline.has_tag_name("hyperlink") {
                    flush_run(&mut p_text, &mut buf, buf_bold, buf_italic);
                    let link_text =
                        docx_runs_markdown(inline.children().filter(|node| node.has_tag_name("r")));
                    let rel_id = inline
                        .attributes()
                        .find(|attr| attr.name() == "id")
                        .map(|attr| attr.value());
                    if let Some(url) = rel_id.and_then(|id| rels.get(id)) {
                        p_text.push_str(&format!("[{}](<{}>)", link_text, url));
                    } else {
                        p_text.push_str(&link_text);
                    }
                    continue;
                }

                let r = inline;
                let (run_text, is_bold, is_italic) = docx_run_style_text(r);

                if !run_text.is_empty() {
                    if !buf.is_empty() && (is_bold != buf_bold || is_italic != buf_italic) {
                        flush_run(&mut p_text, &mut buf, buf_bold, buf_italic);
                    }
                    buf_bold = is_bold;
                    buf_italic = is_italic;
                    buf.push_str(&run_text);
                }

                // Check for embedded images — just emit alt text, skip filesystem export
                for drawing in r.children().filter(|n| n.has_tag_name("drawing")) {
                    for blip in drawing.descendants().filter(|n| n.has_tag_name("blip")) {
                        if let Some(_embed_id) = blip
                            .attributes()
                            .find(|a| a.name() == "embed" || a.name() == "link")
                            .map(|a| a.value())
                        {
                            flush_run(&mut p_text, &mut buf, buf_bold, buf_italic);
                            p_text.push_str("[image]");
                        }
                    }
                }
            }
            flush_run(&mut p_text, &mut buf, buf_bold, buf_italic);

            if !p_text.is_empty() {
                md_out.push_str(&prefix);
                md_out.push_str(&p_text);
                md_out.push_str("\n\n");
            } else if is_heading {
                // Empty heading
            } else {
                md_out.push_str("\n");
            }
        } else if child.has_tag_name("tbl") {
            let mut rows = Vec::new();
            for tr in child.children().filter(|n| n.has_tag_name("tr")) {
                let mut row = Vec::new();
                for tc in tr.children().filter(|n| n.has_tag_name("tc")) {
                    let mut cell_text = String::new();
                    for p in tc.children().filter(|n| n.has_tag_name("p")) {
                        for r in p.children().filter(|n| n.has_tag_name("r")) {
                            for t in r.children().filter(|n| n.has_tag_name("t")) {
                                cell_text.push_str(t.text().unwrap_or(""));
                            }
                        }
                    }
                    row.push(cell_text.replace('|', "\\|").trim().to_string());
                }
                rows.push(row);
            }

            if !rows.is_empty() {
                let num_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                if num_cols > 0 {
                    for (row_idx, row) in rows.iter().enumerate() {
                        let mut padded_row = row.clone();
                        while padded_row.len() < num_cols {
                            padded_row.push(String::new());
                        }
                        md_out.push_str("| ");
                        md_out.push_str(&padded_row.join(" | "));
                        md_out.push_str(" |\n");

                        if row_idx == 0 {
                            md_out.push_str("|");
                            for _ in 0..num_cols {
                                md_out.push_str(" --- |");
                            }
                            md_out.push_str("\n");
                        }
                    }
                    md_out.push_str("\n");
                }
            }
        }
    }

    Ok(md_out)
}

fn read_zip_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> anyhow::Result<String> {
    let mut file = archive.by_name(name)?;
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    Ok(content)
}

fn flush_run(out: &mut String, buf: &mut String, bold: bool, italic: bool) {
    if buf.is_empty() {
        return;
    }
    if bold && italic {
        out.push_str(&format!("***{}***", buf));
    } else if bold {
        out.push_str(&format!("**{}**", buf));
    } else if italic {
        out.push_str(&format!("*{}*", buf));
    } else {
        out.push_str(buf);
    }
    buf.clear();
}

fn docx_run_style_text(run: roxmltree::Node<'_, '_>) -> (String, bool, bool) {
    let props = run.children().find(|node| node.has_tag_name("rPr"));
    let text = run
        .children()
        .filter(|node| node.has_tag_name("t"))
        .filter_map(|node| node.text())
        .collect::<String>();
    (
        text,
        props.is_some_and(|node| node.children().any(|child| child.has_tag_name("b"))),
        props.is_some_and(|node| node.children().any(|child| child.has_tag_name("i"))),
    )
}

fn docx_runs_markdown<'a>(runs: impl Iterator<Item = roxmltree::Node<'a, 'a>>) -> String {
    let mut out = String::new();
    let mut buf = String::new();
    let mut buf_bold = false;
    let mut buf_italic = false;
    for run in runs {
        let (text, bold, italic) = docx_run_style_text(run);
        if text.is_empty() {
            continue;
        }
        if !buf.is_empty() && (bold != buf_bold || italic != buf_italic) {
            flush_run(&mut out, &mut buf, buf_bold, buf_italic);
        }
        buf_bold = bold;
        buf_italic = italic;
        buf.push_str(&text);
    }
    flush_run(&mut out, &mut buf, buf_bold, buf_italic);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn docx_headings_and_paragraph() {
        let buf = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(buf);
        let opts = SimpleFileOptions::default();

        zip.start_file("word/_rels/document.xml.rels", opts)
            .unwrap();
        zip.write_all(
            br#"<Relationships><Relationship Id="rId1" Target="https://example.com"/></Relationships>"#,
        )
        .unwrap();

        zip.start_file("word/document.xml", opts).unwrap();
        zip.write_all(
            br##"<w:document xmlns:w="w" xmlns:r="r"><w:body>
              <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>
              <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>bold</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>ital</w:t></w:r></w:p>
              <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/></w:numPr></w:pPr><w:r><w:t>item</w:t></w:r></w:p>
              <w:p><w:hyperlink r:id="rId1"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>
              <w:tbl>
                <w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr>
                <w:tr><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>2</w:t></w:r></w:p></w:tc></w:tr>
              </w:tbl>
            </w:body></w:document>"##,
        )
        .unwrap();

        let docx_bytes = zip.finish().unwrap().into_inner();

        let md = docx_to_markdown(&docx_bytes).unwrap();

        assert!(md.contains("# Title"), "heading -> #\n{md}");
        assert!(md.contains("**bold**"), "bold run\n{md}");
        assert!(md.contains("*ital*"), "italic run\n{md}");
        assert!(md.contains("- item"), "list item\n{md}");
        assert!(
            md.contains("[link](<https://example.com>)"),
            "hyperlink\n{md}"
        );
        assert!(md.contains("| A | B |"), "table header row\n{md}");
        assert!(md.contains("| --- | --- |"), "table separator\n{md}");
    }
}
