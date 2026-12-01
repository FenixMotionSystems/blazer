//! Page-chunked, incremental PDF conversion (spec 2026-07-28, §2.2-§2.5).
//!
//! The whole-document path could not survive a 3,200-page manual: one OCR call
//! with one deadline never finishes, and the model got the preview line. So the
//! document is split into chunks (see `pdf::split_pages`), each chunk is text-
//! extracted on its own, only the chunks with no text layer go to OCR with a
//! deadline **per chunk**, and the results are stitched back with a header per
//! page range. A chunk that fails leaves a visible gap marker and the rest of
//! the document still arrives.
//!

use std::path::PathBuf;
use std::time::Duration;

use futures::stream::{self, StreamExt};

use super::pdf;
use super::ConvertOutcome;

pub const DEFAULT_CHUNK_PAGES: usize = 50;
pub const DEFAULT_OCR_CONCURRENCY: usize = 3;
pub const DEFAULT_PER_CHUNK_TIMEOUT_SECS: u64 = 25;

/// How much of the document is converted at a time and how hard it may hit the
/// OCR service.
#[derive(Debug, Clone, Copy)]
pub struct ChunkPlan {
    pub chunk_pages: usize,
    pub ocr_concurrency: usize,
    pub per_chunk_timeout: Duration,
}

impl Default for ChunkPlan {
    fn default() -> Self {
        Self {
            chunk_pages: DEFAULT_CHUNK_PAGES,
            ocr_concurrency: DEFAULT_OCR_CONCURRENCY,
            per_chunk_timeout: Duration::from_secs(DEFAULT_PER_CHUNK_TIMEOUT_SECS),
        }
    }
}

impl From<&crate::config::PdfConfig> for ChunkPlan {
    fn from(config: &crate::config::PdfConfig) -> Self {
        Self {
            chunk_pages: config.chunk_pages.max(1),
            ocr_concurrency: config.ocr_concurrency.max(1),
            per_chunk_timeout: Duration::from_secs(config.per_chunk_timeout_secs.max(1)),
        }
    }
}

/// Where a chunk's markdown came from — the model reads it, the operator logs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkSource {
    /// Found on disk: neither extracted nor OCR'd this time.
    Cached,
    /// The chunk had a text layer of its own.
    Text,
    /// The chunk had no text: this is the OCR's answer.
    Ocr,
    /// OCR failed or timed out; the chunk is a gap marker.
    Failed,
}

impl ChunkSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cached => "cached",
            Self::Text => "text layer",
            Self::Ocr => "OCR",
            Self::Failed => "OCR failed",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConvertedChunk {
    pub start: u32,
    pub end: u32,
    pub markdown: String,
    pub source: ChunkSource,
}

impl ConvertedChunk {
    /// The page-range header the spec asks for (§2.5). It doubles as the page
    /// index the injection note shows the model, so both always agree.
    pub fn header(&self) -> String {
        format!("<!-- pages {}–{} -->", self.start, self.end)
    }
}

#[derive(Debug, Clone)]
pub struct ChunkedPdf {
    pub total_pages: u32,
    pub chunks: Vec<ConvertedChunk>,
}

impl ChunkedPdf {
    /// The whole document, chunk by chunk, every one under its page header.
    pub fn stitched(&self) -> String {
        self.chunks
            .iter()
            .map(|chunk| format!("{}\n{}", chunk.header(), chunk.markdown.trim()))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// One line per chunk: what page range it covers, how big it is and where it
    /// came from. This is the page index the model gets when the text does not
    /// fit in the injection cap.
    pub fn page_index(&self) -> String {
        self.chunks
            .iter()
            .map(|chunk| {
                format!(
                    "{} {} chars ({})",
                    chunk.header(),
                    chunk.markdown.chars().count(),
                    chunk.source.label()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn failed_chunks(&self) -> usize {
        self.chunks
            .iter()
            .filter(|chunk| chunk.source == ChunkSource::Failed)
            .count()
    }
}

/// The per-chunk sidecar cache: `<file>.chunk-<start>-<end>.md` beside the PDF.
///
/// Beside the file, not in a hidden directory, because the whole point is that a
/// re-run finds what an interrupted one left. `sweep_orphan_assets` and the
/// delete path know this name too: the chunks of a live attachment are part of
/// it, and they go when its bytes go.
pub struct ChunkCache {
    file: PathBuf,
}

impl ChunkCache {
    pub fn beside(file: impl Into<PathBuf>) -> Self {
        Self { file: file.into() }
    }

    pub fn path(&self, start: u32, end: u32) -> PathBuf {
        let mut name = self
            .file
            .file_name()
            .map(|name| name.to_os_string())
            .unwrap_or_default();
        name.push(format!(".chunk-{start}-{end}.md"));
        self.file.with_file_name(name)
    }

    async fn read(&self, start: u32, end: u32) -> Option<String> {
        let cached = tokio::fs::read_to_string(self.path(start, end)).await.ok()?;
        (!cached.trim().is_empty()).then_some(cached)
    }

    async fn write(&self, start: u32, end: u32, markdown: &str) {
        let path = self.path(start, end);
        if let Err(error) = tokio::fs::write(&path, markdown).await {
            // A cache we cannot write costs time, never correctness.
            tracing::warn!(path = %path.display(), %error, "could not cache a PDF chunk");
        }
    }
}

/// Convert `bytes` chunk by chunk: text first, OCR only where there is none.
pub async fn convert(
    bytes: &[u8],
    cache: &ChunkCache,
    plan: &ChunkPlan,
) -> Result<ChunkedPdf, String> {
    let chunks = pdf::split_pages(bytes, plan.chunk_pages)?;
    let total_pages = chunks.last().map(|chunk| chunk.end).unwrap_or(0);
    let workers = plan.ocr_concurrency.max(1);
    // `buffered` keeps the chunks in page order while running `workers` of them
    // at a time: order matters for the stitch, the concurrency is the budget.
    let converted = stream::iter(
        chunks
            .into_iter()
            .map(|chunk| async move { convert_chunk(chunk, cache, plan).await }),
    )
    .buffered(workers)
    .collect::<Vec<_>>()
    .await;
    Ok(ChunkedPdf {
        total_pages,
        chunks: converted,
    })
}

async fn convert_chunk(
    chunk: pdf::PdfChunk,
    cache: &ChunkCache,
    plan: &ChunkPlan,
) -> ConvertedChunk {
    if let Some(markdown) = cache.read(chunk.start, chunk.end).await {
        return ConvertedChunk {
            start: chunk.start,
            end: chunk.end,
            markdown,
            source: ChunkSource::Cached,
        };
    }

    // 1. The text layer first: free, instant, and a digital document never
    //    touches the OCR at all.
    let bytes = chunk.bytes.clone();
    let extracted = tokio::task::spawn_blocking(move || pdf::pdf_to_text(&bytes))
        .await
        .unwrap_or(ConvertOutcome::NeedsOcr);
    if let ConvertOutcome::Text(text) = extracted {
        cache.write(chunk.start, chunk.end, &text).await;
        return ConvertedChunk {
            start: chunk.start,
            end: chunk.end,
            markdown: text,
            source: ChunkSource::Text,
        };
    }

    // 2. Only this chunk goes to the OCR, with the deadline applied here, per
    //    chunk. A failure is a gap marker, never the whole document.
    match ocr_chunk(&chunk.bytes, plan.per_chunk_timeout).await {
        Ok(markdown) if !markdown.trim().is_empty() => {
            let markdown = markdown.trim().to_string();
            cache.write(chunk.start, chunk.end, &markdown).await;
            ConvertedChunk {
                start: chunk.start,
                end: chunk.end,
                markdown,
                source: ChunkSource::Ocr,
            }
        }
        Ok(_) => failed_chunk(chunk.start, chunk.end, "empty answer"),
        Err(error) => failed_chunk(chunk.start, chunk.end, &error),
    }
}

fn failed_chunk(start: u32, end: u32, reason: &str) -> ConvertedChunk {
    // Deliberately not cached: an OCR that failed once may work on the retry, and
    // caching the failure would make the gap permanent.
    tracing::warn!(start, end, reason, "PDF chunk left unconverted");
    ConvertedChunk {
        start,
        end,
        markdown: format!("> [pages {start}–{end}: OCR failed, skipped]"),
        source: ChunkSource::Failed,
    }
}

/// OCR one chunk, staging it exactly as the whole-document path did.
async fn ocr_chunk(bytes: &[u8], timeout: Duration) -> Result<String, String> {
    let (staged, url) = crate::ocr_handlers::stage_pdf_for_glmocr(bytes).await?;
    let answer = tokio::time::timeout(timeout, crate::ocr_handlers::glmocr_parse(vec![url])).await;
    let _ = tokio::fs::remove_file(&staged).await;
    match answer {
        Ok(Ok(ocr)) => Ok(ocr.markdown_result),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(format!("timed out after {}s", timeout.as_secs())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_convert::test_support::{pdf_with_text_pages, FakeOcr, OcrCall, Reply};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn temp_cache() -> (tempfile::TempDir, ChunkCache) {
        let dir = tempfile::tempdir().expect("temp dir");
        let cache = ChunkCache::beside(dir.path().join("doc.pdf"));
        (dir, cache)
    }

    fn fast_plan(chunk_pages: usize, concurrency: usize) -> ChunkPlan {
        ChunkPlan {
            chunk_pages,
            ocr_concurrency: concurrency,
            per_chunk_timeout: Duration::from_secs(5),
        }
    }

    #[tokio::test]
    async fn text_chunks_never_reach_the_ocr() {
        let ocr = FakeOcr::start(Arc::new(|_: &OcrCall| Reply::markdown("SHOULD-NOT-BE-CALLED"))).await;
        let (_dir, cache) = temp_cache();
        let bytes = pdf_with_text_pages(4, &[1, 2, 3, 4]);

        let converted = convert(&bytes, &cache, &fast_plan(2, 3)).await.expect("converts");

        assert_eq!(converted.total_pages, 4);
        assert_eq!(converted.chunks.len(), 2);
        assert!(converted
            .chunks
            .iter()
            .all(|chunk| chunk.source == ChunkSource::Text));
        assert_eq!(ocr.call_count(), 0, "a digital PDF costs no OCR at all");
    }

    #[tokio::test]
    async fn only_the_scanned_chunk_is_ocred() {
        let ocr = FakeOcr::start(Arc::new(|call: &OcrCall| {
            Reply::markdown(format!("OCR-{}P", call.pages))
        }))
        .await;
        let (_dir, cache) = temp_cache();
        let bytes = pdf_with_text_pages(4, &[1, 2]);

        let converted = convert(&bytes, &cache, &fast_plan(2, 3)).await.expect("converts");

        let sources: Vec<ChunkSource> = converted.chunks.iter().map(|c| c.source).collect();
        assert_eq!(sources, vec![ChunkSource::Text, ChunkSource::Ocr]);
        let calls = ocr.calls();
        assert_eq!(calls.len(), 1, "only the scanned chunk goes out");
        assert_eq!(calls[0].pages, 2, "and it is a chunk, not the document");
        assert!(
            calls[0].text.trim().is_empty(),
            "what went out is the scan, with no text of its own: {:?}",
            calls[0].text
        );
    }

    #[tokio::test]
    async fn a_failing_chunk_leaves_a_marker_and_the_rest_still_converts() {
        let served = Arc::new(AtomicUsize::new(0));
        let counter = served.clone();
        let _ocr = FakeOcr::start(Arc::new(move |_: &OcrCall| {
            if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                Reply::failing(axum::http::StatusCode::BAD_GATEWAY)
            } else {
                Reply::markdown("SECOND-CHUNK-OCR")
            }
        }))
        .await;
        let (_dir, cache) = temp_cache();
        // One text chunk, then two scanned ones.
        let bytes = pdf_with_text_pages(6, &[1, 2]);

        let converted = convert(&bytes, &cache, &fast_plan(2, 1)).await.expect("converts");

        let sources: Vec<ChunkSource> = converted.chunks.iter().map(|c| c.source).collect();
        assert_eq!(
            sources,
            vec![
                ChunkSource::Text,
                ChunkSource::Failed,
                ChunkSource::Ocr
            ],
            "one failed chunk must not take the rest with it"
        );
        assert_eq!(
            converted.chunks[1].markdown,
            "> [pages 3–4: OCR failed, skipped]",
            "the gap is visible and names its pages"
        );
        assert_eq!(converted.chunks[2].markdown, "SECOND-CHUNK-OCR");
        assert_eq!(converted.failed_chunks(), 1);
    }

    #[tokio::test]
    async fn the_ocr_deadline_is_per_chunk_not_per_document() {
        // Each chunk answers in 600 ms. With a 1 s deadline that is three
        // successes; a document-wide 1 s deadline would have cut the second and
        // third. This is the whole point of §2.2.
        let ocr = FakeOcr::start(Arc::new(|_: &OcrCall| {
            Reply::markdown("SLOW-BUT-OK").delayed(Duration::from_millis(600))
        }))
        .await;
        let (_dir, cache) = temp_cache();
        let bytes = pdf_with_text_pages(6, &[]);
        let plan = ChunkPlan {
            chunk_pages: 2,
            ocr_concurrency: 1,
            per_chunk_timeout: Duration::from_secs(1),
        };

        let converted = convert(&bytes, &cache, &plan).await.expect("converts");

        assert_eq!(ocr.call_count(), 3);
        assert!(
            converted
                .chunks
                .iter()
                .all(|chunk| chunk.source == ChunkSource::Ocr),
            "every chunk got its own deadline: {:?}",
            converted.chunks.iter().map(|c| c.source).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn the_worker_pool_runs_at_most_ocr_concurrency_chunks() {
        // The rendezvous only releases when two requests are in flight at once:
        // a serial pipeline would leave the first one waiting for the timeout.
        let ocr = FakeOcr::start_meeting(
            Arc::new(|_: &OcrCall| Reply::markdown("PARALLEL")),
            2,
        )
        .await;
        let (_dir, cache) = temp_cache();
        let bytes = pdf_with_text_pages(6, &[]);

        let converted = convert(&bytes, &cache, &fast_plan(2, 2)).await.expect("converts");

        assert_eq!(converted.chunks.len(), 3);
        assert!(ocr.max_in_flight() >= 2, "two chunks ran at once");
        assert!(
            ocr.max_in_flight() <= 2,
            "and never more than the configured 2: {}",
            ocr.max_in_flight()
        );
    }

    #[tokio::test]
    async fn the_stitch_carries_one_header_per_page_range_in_order() {
        let _ocr = FakeOcr::start(Arc::new(|call: &OcrCall| Reply::markdown(format!("OCR of {} pages", call.pages)))).await;
        let (_dir, cache) = temp_cache();
        let bytes = pdf_with_text_pages(6, &[1, 2]);

        let converted = convert(&bytes, &cache, &fast_plan(2, 2)).await.expect("converts");
        let stitched = converted.stitched();

        let first = stitched.find("<!-- pages 1–2 -->").expect("first header");
        let second = stitched.find("<!-- pages 3–4 -->").expect("second header");
        let third = stitched.find("<!-- pages 5–6 -->").expect("third header");
        assert!(first < second && second < third, "page order: {stitched}");
        assert!(stitched.contains("OCR of 2 pages"), "{stitched}");

        let index = converted.page_index();
        assert!(index.contains("<!-- pages 1–2 -->") && index.contains("text layer"), "{index}");
        assert!(index.contains("(OCR)"), "{index}");
    }
}
