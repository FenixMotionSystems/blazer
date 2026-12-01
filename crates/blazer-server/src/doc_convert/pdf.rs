use crate::doc_convert::ConvertOutcome;

/// Extract a PDF's text layer, page by page.
///
/// Uses `pdf_oxide` (pure Rust, MIT/Apache). It replaced `pdf-extract`, which
/// PANICKED with "missing unicode map and encoding" on any PDF whose fonts use a
/// custom encoding without a ToUnicode map — i.e. essentially every LaTeX /
/// xdvipdfmx document, including the ESP32-P4 datasheet that surfaced this. That
/// panic made a perfectly digital 102-page PDF look scanned, so it was misrouted
/// to OCR (which then timed out) and the agent got nothing.
///
/// A PDF with no text layer (a real scan) still yields `NeedsOcr` — that is the
/// legitimate OCR path.
pub fn pdf_to_text(bytes: &[u8]) -> ConvertOutcome {
    // Defence in depth: a third-party parser fed untrusted input must never be
    // able to unwind into the upload handler, whatever crate is underneath.
    let extracted =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| extract_text_layer(bytes)));
    match extracted {
        Ok(Some(text)) if !text.trim().is_empty() => ConvertOutcome::Text(text.trim().to_string()),
        // No text layer, a parse error, or a panic → let OCR try.
        _ => {
            report_silent_extraction_failure(bytes);
            ConvertOutcome::NeedsOcr
        }
    }
}

/// Say something when a PDF that *does* have text produces none.
///
/// The classification is advisory and deliberately CANNOT veto extraction. That
/// direction is the dangerous one: calling a digital document "scanned" sends it
/// to OCR, which is precisely the failure `pdf_oxide` was adopted to end — the
/// ESP32-P4 datasheet looked like a scan because the old parser panicked, and
/// the agent got nothing while OCR timed out.
///
/// Used the other way round it is free information. If the classifier says the
/// document is text-based and extraction still came back empty, that is not a
/// scan needing OCR: it is our parser failing on a file it should have handled,
/// and today that is indistinguishable from a legitimate scan. Nobody would ever
/// find out, because the fallback quietly produces a plausible answer.
fn report_silent_extraction_failure(bytes: &[u8]) {
    let Ok(classification) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_inspector::classify_pdf_mem(bytes)
    })) else {
        return;
    };
    let Ok(classification) = classification else {
        return;
    };

    let kind = format!("{:?}", classification.pdf_type);
    // Scanned/Image are the honest OCR path; only a text-bearing document
    // reaching here is a problem worth a operator's attention.
    if kind.contains("Scanned") || kind.contains("Image") {
        return;
    }
    tracing::warn!(
        classification = %kind,
        "a PDF the classifier calls text-bearing extracted to nothing — routed to \
         OCR, but this looks like an extraction failure rather than a scan"
    );
}

/// Concatenate every page's text. A page that fails to extract is skipped rather
/// than failing the whole document — one broken page shouldn't lose the other 101.
fn extract_text_layer(bytes: &[u8]) -> Option<String> {
    let doc = pdf_oxide::PdfDocument::from_bytes(bytes.to_vec()).ok()?;
    let pages = doc.page_count().ok()?;
    let mut out = String::new();
    for page in 0..pages {
        if let Ok(text) = doc.extract_text(page) {
            out.push_str(&text);
            out.push('\n');
        }
    }
    Some(out)
}

/// A slice of a PDF: pages `start..=end` (1-based), as a standalone document.
#[derive(Debug, Clone)]
pub struct PdfChunk {
    pub start: u32,
    pub end: u32,
    pub bytes: Vec<u8>,
}

/// Cut a PDF into standalone documents of at most `chunk_pages` pages each.
///
/// Why (spec 2026-07-28, §2.1): glmocr is believed to top out around 100 pages,
/// and a 3,200-page manual cannot finish inside one OCR deadline, so the
/// document is converted a chunk at a time — "trabaja 32 veces pero de poco en
/// poco". Each chunk is a real PDF (its own catalog, page tree, fonts and
/// content streams) because the OCR service is handed that file alone.
///
/// `chunk_pages` of 0 is an error rather than a loop: the caller's default is
/// 50 and a misconfiguration must not hang an upload.
pub fn split_pages(bytes: &[u8], chunk_pages: usize) -> Result<Vec<PdfChunk>, String> {
    if chunk_pages == 0 {
        return Err("chunk_pages must be at least 1".to_string());
    }
    let doc = lopdf::Document::load_mem(bytes).map_err(|e| format!("cannot parse PDF: {e}"))?;
    if doc.is_encrypted() {
        // Encrypted pages need a password we do not have; the caller falls back
        // to the whole-document path.
        return Err("encrypted PDF".to_string());
    }
    let total = doc.get_pages().len() as u32;
    if total == 0 {
        return Err("PDF has no pages".to_string());
    }
    let mut chunks = Vec::new();
    let size = chunk_pages as u32;
    let mut start = 1;
    while start <= total {
        let end = (start + size - 1).min(total);
        chunks.push(PdfChunk {
            start,
            end,
            bytes: extract_pages(&doc, start, end)?,
        });
        start = end + 1;
    }
    Ok(chunks)
}

/// Build a one-chunk document holding pages `start..=end` of `src`.
///
/// Only the objects those pages reach are copied (page dict, contents, fonts,
/// images, annotations), so a 3,200-page source is not cloned 64 times. The
/// page tree is rebuilt with a single `/Pages` node so each chunk parses on its
/// own — pdf_oxide and glmocr both need a complete file, not a subset.
fn extract_pages(src: &lopdf::Document, start: u32, end: u32) -> Result<Vec<u8>, String> {
    use lopdf::{dictionary, Object};

    let pages = src.get_pages();
    let mut out = lopdf::Document::with_version("1.5");
    let pages_id = out.new_object_id();
    let mut map = std::collections::BTreeMap::new();
    let mut kids: Vec<Object> = Vec::new();

    // Attributes a page may inherit from an ancestor node instead of carrying
    // it. Dropping /Parent (which we must, or the copy would drag the whole
    // original tree in and recurse forever) loses that inheritance, so it is
    // resolved here and written into the page itself.
    let inherited_keys: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];

    for page_number in start..=end {
        let Some(page_id) = pages.get(&page_number).copied() else {
            continue;
        };
        let new_id = copy_object(src, &mut out, &mut map, page_id)?;

        let mut inherited = Vec::new();
        for key in inherited_keys {
            if src
                .get_dictionary(page_id)
                .map(|dict| dict.has(key))
                .unwrap_or(false)
            {
                continue;
            }
            if let Some(value) = inherited_attr(src, page_id, key) {
                inherited.push((key.to_vec(), remap_object(src, &mut out, &mut map, value)?));
            }
        }

        let page = out
            .get_object_mut(new_id)
            .map_err(|e| format!("copied page is missing: {e}"))?;
        let dict = page
            .as_dict_mut()
            .map_err(|e| format!("copied page is not a dictionary: {e}"))?;
        for (key, value) in inherited {
            dict.set(key, value);
        }
        dict.set("Parent", Object::Reference(pages_id));
        kids.push(Object::Reference(new_id));
    }

    if kids.is_empty() {
        return Err(format!("no pages in range {start}-{end}"));
    }
    let count = kids.len() as i64;
    out.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => Object::Array(kids),
            "Count" => count,
        }),
    );
    let catalog_id = out.add_object(Object::Dictionary(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    }));
    out.trailer.set("Root", Object::Reference(catalog_id));

    let mut buf = Vec::new();
    out.save_to(&mut buf)
        .map_err(|e| format!("cannot write chunk PDF: {e}"))?;
    Ok(buf)
}

/// Look up a page attribute up its `/Parent` chain.
///
/// Bounded: a malformed or cyclic tree must not hang the upload handler.
fn inherited_attr(src: &lopdf::Document, page_id: lopdf::ObjectId, key: &[u8]) -> Option<lopdf::Object> {
    let mut current = page_id;
    for _ in 0..32 {
        let dict = src.get_dictionary(current).ok()?;
        if let Ok(value) = dict.get(key) {
            return Some(value.clone());
        }
        current = dict
            .get(b"Parent")
            .and_then(lopdf::Object::as_reference)
            .ok()?;
    }
    None
}

fn copy_object(
    src: &lopdf::Document,
    out: &mut lopdf::Document,
    map: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
    id: lopdf::ObjectId,
) -> Result<lopdf::ObjectId, String> {
    if let Some(new_id) = map.get(&id) {
        return Ok(*new_id);
    }
    let object = src
        .get_object(id)
        .map_err(|e| format!("cannot read object {id:?}: {e}"))?
        .clone();
    let new_id = out.new_object_id();
    // Registered BEFORE the children are copied so a cycle stops here instead
    // of recursing.
    map.insert(id, new_id);
    let copied = remap_object(src, out, map, object)?;
    out.objects.insert(new_id, copied);
    Ok(new_id)
}

/// Copy an object into `out`, re-pointing every reference at its copy.
///
/// `/Parent` is dropped: it is the one back-edge that makes the page tree
/// cyclic, and it is rewritten by the caller (page → the chunk's `/Pages`).
fn remap_object(
    src: &lopdf::Document,
    out: &mut lopdf::Document,
    map: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
    object: lopdf::Object,
) -> Result<lopdf::Object, String> {
    use lopdf::Object;
    Ok(match object {
        Object::Reference(id) => Object::Reference(copy_object(src, out, map, id)?),
        Object::Array(items) => {
            let mut copied = Vec::with_capacity(items.len());
            for item in items {
                copied.push(remap_object(src, out, map, item)?);
            }
            Object::Array(copied)
        }
        Object::Dictionary(dict) => Object::Dictionary(remap_dict(src, out, map, &dict)?),
        Object::Stream(stream) => {
            let dict = remap_dict(src, out, map, &stream.dict)?;
            Object::Stream(lopdf::Stream::new(dict, stream.content))
        }
        other => other,
    })
}

fn remap_dict(
    src: &lopdf::Document,
    out: &mut lopdf::Document,
    map: &mut std::collections::BTreeMap<lopdf::ObjectId, lopdf::ObjectId>,
    dict: &lopdf::Dictionary,
) -> Result<lopdf::Dictionary, String> {
    let mut copied = lopdf::Dictionary::new();
    for (key, value) in dict.iter() {
        if key.as_slice() == b"Parent" {
            continue;
        }
        copied.set(key.clone(), remap_object(src, out, map, value.clone())?);
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pdf_is_needs_ocr() {
        // A minimal valid PDF with no text content
        let minimal_pdf = b"%PDF-1.0
1 0 obj
<< /Type /Catalog /Pages 2 0 R >>
endobj
2 0 obj
<< /Type /Pages /Kids [] /Count 0 >>
endobj
xref
0 3
0000000000 65535 f 
0000000009 00000 n 
0000000058 00000 n 
trailer
<< /Size 3 /Root 1 0 R >>
startxref
109
%%EOF";
        let result = pdf_to_text(minimal_pdf);
        assert_eq!(
            result,
            ConvertOutcome::NeedsOcr,
            "empty PDF should be NeedsOcr"
        );
    }

    #[test]
    fn invalid_pdf_is_needs_ocr() {
        let result = pdf_to_text(b"not a pdf at all");
        assert_eq!(
            result,
            ConvertOutcome::NeedsOcr,
            "invalid PDF should be NeedsOcr"
        );
    }

    /// Regression for the ESP32-P4 datasheet class of failure: a LaTeX-produced
    /// PDF whose fonts carry no ToUnicode map. `pdf-extract` PANICKED on these, so
    /// a digital 102-page document was misrouted to OCR; the text layer must come
    /// out instead. Runs only when the sample is present (multi-MB, not in-repo).
    #[test]
    fn latex_pdf_without_tounicode_yields_text_not_ocr() {
        let sample = std::path::Path::new("/home/user/Descargas/esp32-p4_datasheet_en.pdf");
        let Ok(bytes) = std::fs::read(sample) else {
            eprintln!("skipping: sample PDF not present at {}", sample.display());
            return;
        };
        match pdf_to_text(&bytes) {
            ConvertOutcome::Text(text) => assert!(
                text.len() > 100_000,
                "expected the full text layer (~190k chars), got {}",
                text.len()
            ),
            other => panic!("expected Text for a digital PDF, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod classification_tests {
    use super::*;

    /// The classifier runs on the failure path, so it is handed the very bytes
    /// the parser already choked on. Feeding a third-party crate hostile input
    /// and letting it unwind would turn a graceful fallback into a crash in the
    /// upload handler — worse than the problem it reports on.
    #[test]
    fn hostile_bytes_reach_the_classifier_without_unwinding() {
        for bytes in [
            b"%PDF-1.4".as_slice(),
            b"%PDF-1.7\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer".as_slice(),
            &[0x25, 0x50, 0x44, 0x46, 0x00, 0xff, 0xfe],
        ] {
            report_silent_extraction_failure(bytes);
        }
    }

    #[test]
    fn a_malformed_pdf_still_falls_back_instead_of_panicking() {
        // The classifier runs on the failure path, so it gets fed the same
        // untrusted bytes the parser choked on. It must not turn a fallback
        // into a crash.
        assert!(matches!(
            pdf_to_text(b"%PDF-1.4 not really a pdf at all"),
            ConvertOutcome::NeedsOcr
        ));
        assert!(matches!(pdf_to_text(&[]), ConvertOutcome::NeedsOcr));
        assert!(matches!(
            pdf_to_text(&[0xff; 4096]),
            ConvertOutcome::NeedsOcr
        ));
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;
    use lopdf::{dictionary, Object, Stream};

    /// A PDF built in the test itself: `pages` pages, each carrying "Page N" in
    /// its text layer. No multi-MB fixture lives in the repo.
    fn pdf_with_pages(pages: u32) -> Vec<u8> {
        let mut doc = lopdf::Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let resources = dictionary! {
            "Font" => dictionary! { "F1" => Object::Reference(font_id) },
        };
        let mut kids = Vec::new();
        for page in 1..=pages {
            let content = format!("BT /F1 12 Tf 72 720 Td (Page {page}) Tj ET");
            let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Contents" => Object::Reference(content_id),
                "Resources" => resources.clone(),
            });
            kids.push(Object::Reference(page_id));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids,
                "Count" => pages as i64,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
        });
        doc.trailer.set("Root", Object::Reference(catalog_id));
        let mut out = Vec::new();
        doc.save_to(&mut out).expect("build the fixture pdf");
        out
    }

    #[test]
    fn split_pages_cuts_on_chunk_boundaries() {
        let bytes = pdf_with_pages(120);
        let chunks = split_pages(&bytes, 50).expect("a valid pdf splits");
        let ranges: Vec<(u32, u32)> = chunks.iter().map(|c| (c.start, c.end)).collect();
        assert_eq!(ranges, vec![(1, 50), (51, 100), (101, 120)]);
    }

    #[test]
    fn each_chunk_is_an_independent_pdf_with_only_its_own_pages() {
        let bytes = pdf_with_pages(120);
        let chunks = split_pages(&bytes, 50).expect("a valid pdf splits");
        assert_eq!(chunks.len(), 3);
        for chunk in &chunks {
            assert!(
                chunk.bytes.starts_with(b"%PDF-"),
                "chunk {}-{} must be a pdf of its own",
                chunk.start,
                chunk.end
            );
            let doc = pdf_oxide::PdfDocument::from_bytes(chunk.bytes.clone())
                .expect("chunk parses on its own");
            assert_eq!(
                doc.page_count().expect("page count") as u32,
                chunk.end - chunk.start + 1,
                "chunk {}-{} keeps exactly its pages",
                chunk.start,
                chunk.end
            );
            let text = match pdf_to_text(&chunk.bytes) {
                ConvertOutcome::Text(text) => text,
                other => panic!(
                    "chunk {}-{} should have a text layer, got {other:?}",
                    chunk.start, chunk.end
                ),
            };
            assert!(
                text.contains(&format!("Page {}", chunk.start)),
                "first page of {}-{} is in the chunk: {text}",
                chunk.start,
                chunk.end
            );
            assert!(
                text.contains(&format!("Page {}", chunk.end)),
                "last page of {}-{} is in the chunk: {text}",
                chunk.start,
                chunk.end
            );
            // The page after the chunk must NOT be there: that is the whole
            // point — a chunk carries its pages, not the document.
            if chunk.end < 120 {
                assert!(
                    !text.contains(&format!("Page {}", chunk.end + 1)),
                    "chunk {}-{} leaked page {}: {text}",
                    chunk.start,
                    chunk.end,
                    chunk.end + 1
                );
            }
        }
    }

    #[test]
    fn a_document_that_fits_in_one_chunk_stays_one_chunk() {
        let bytes = pdf_with_pages(7);
        let chunks = split_pages(&bytes, 50).expect("a valid pdf splits");
        assert_eq!(chunks.len(), 1);
        assert_eq!((chunks[0].start, chunks[0].end), (1, 7));
    }

    #[test]
    fn a_chunk_size_of_zero_is_refused_instead_of_looping() {
        let bytes = pdf_with_pages(3);
        assert!(split_pages(&bytes, 0).is_err());
    }

    #[test]
    fn bytes_that_are_not_a_pdf_are_an_error_not_a_panic() {
        for bytes in [
            b"not a pdf at all".to_vec(),
            Vec::new(),
            b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n".to_vec(),
        ] {
            let result = split_pages(&bytes, 50);
            assert!(result.is_err(), "expected an error for {bytes:?}");
        }
    }
}
