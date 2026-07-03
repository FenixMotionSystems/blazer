use crate::doc_convert::ConvertOutcome;

pub fn pdf_to_text(bytes: &[u8]) -> ConvertOutcome {
    // pdf-extract doesn't just return Err on bad input — it PANICS on a fair
    // number of malformed / edge-case PDFs (unsupported encodings, broken content
    // streams, …). A plain match would let that unwind out of the upload handler
    // (500) instead of degrading gracefully. Catch the unwind and fall back to OCR.
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }));
    match extracted {
        Ok(Ok(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                ConvertOutcome::NeedsOcr
            } else {
                ConvertOutcome::Text(trimmed.to_string())
            }
        }
        // Err(_) = pdf-extract returned an error; Outer Err = it panicked.
        Ok(Err(_)) | Err(_) => ConvertOutcome::NeedsOcr,
    }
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
}
