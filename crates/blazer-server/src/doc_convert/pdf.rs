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
