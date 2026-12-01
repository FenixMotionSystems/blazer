//! Test-only scaffolding for the PDF conversion path: PDFs built in the test
//! itself, and a fake glmocr.
//!
//! The real OCR lives on aura and is production — tests must never call it. The
//! fake is reached through the same seam production uses (`stage_pdf_for_glmocr`
//! writes the file, `glmocr_parse` POSTs its `file://` URL to
//! `BLAZER_OCR_FULL_URL`), so what the fake sees is exactly what glmocr would
//! see: one staged chunk at a time, never the whole document.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::extract::Json;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;

/// One PDF of `pages` pages, where only the pages in `text_pages` carry a text
/// layer. That is what a half-scanned document looks like to the extractor: the
/// other pages yield nothing at all, which is the legitimate OCR case.
pub fn pdf_with_text_pages(pages: u32, text_pages: &[u32]) -> Vec<u8> {
    use lopdf::{dictionary, Object, Stream};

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
        let content = if text_pages.contains(&page) {
            format!("BT /F1 12 Tf 72 720 Td (Page {page}) Tj ET")
        } else {
            String::new()
        };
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

/// A PDF whose text pages carry `filler_chars` characters each, so a document
/// can be made to overflow the injection cap without shipping a fixture.
pub fn pdf_with_long_pages(pages: u32, text_pages: &[u32], filler_chars: usize) -> Vec<u8> {
    use lopdf::{dictionary, Object, Stream};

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
    let filler = "lorem ipsum dolor sit amet ".repeat(filler_chars / 26 + 1);
    let filler = &filler[..filler_chars];
    let mut kids = Vec::new();
    for page in 1..=pages {
        let content = if text_pages.contains(&page) {
            format!("BT /F1 12 Tf 72 720 Td (Page {page} {filler}) Tj ET")
        } else {
            String::new()
        };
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

/// What the fake answers for one chunk.
#[derive(Debug, Clone)]
pub struct Reply {
    pub markdown: String,
    pub status: StatusCode,
    pub delay: Duration,
}

impl Reply {
    /// A successful answer whose markdown names the pages the fake was given,
    /// so a test can tell which chunk produced it.
    pub fn markdown(markdown: impl Into<String>) -> Self {
        Self {
            markdown: markdown.into(),
            status: StatusCode::OK,
            delay: Duration::ZERO,
        }
    }

    pub fn failing(status: StatusCode) -> Self {
        Self {
            markdown: String::new(),
            status,
            delay: Duration::ZERO,
        }
    }

    pub fn delayed(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// One request the fake served, as glmocr would have seen it.
#[derive(Debug, Clone)]
pub struct OcrCall {
    /// Page count of the staged PDF — the test proves it is a chunk, not the doc.
    pub pages: usize,
    pub text: String,
}

pub type Handler = Arc<dyn Fn(&OcrCall) -> Reply + Send + Sync>;

/// A stand-in for glmocr on 127.0.0.1, with the environment pointed at it.
///
/// Holds `crate::test_env::env_lock()` for as long as it lives: these variables
/// are process-wide and another test reading them mid-flight would be a flake.
pub struct FakeOcr {
    pub base_url: String,
    pub calls: Arc<Mutex<Vec<OcrCall>>>,
    pub max_in_flight: Arc<AtomicUsize>,
    _env: EnvGuard,
}

impl FakeOcr {
    /// A fake that answers every chunk on its own.
    pub async fn start(handler: Handler) -> Self {
        Self::build(handler, 0).await
    }

    /// A fake whose first `parties` concurrent requests meet before answering —
    /// the deterministic way to prove the worker pool is not serial.
    pub async fn start_meeting(handler: Handler, parties: usize) -> Self {
        Self::build(handler, parties).await
    }

    async fn build(handler: Handler, parties: usize) -> Self {
        let env = EnvGuard::lock();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake glmocr");
        let addr = listener.local_addr().expect("fake glmocr address");
        let base_url = format!("http://{addr}");

        let staging = std::env::temp_dir().join(format!("blazer-fake-ocr-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir_all(&staging)
            .await
            .expect("create the OCR staging dir");

        let calls: Arc<Mutex<Vec<OcrCall>>> = Arc::new(Mutex::new(Vec::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let rendezvous = (parties > 0).then(|| Arc::new(tokio::sync::Barrier::new(parties)));

        let state = (
            staging.clone(),
            calls.clone(),
            handler,
            in_flight.clone(),
            max_in_flight.clone(),
            rendezvous.clone(),
        );
        let app = Router::new().route(
            "/glmocr/parse",
            post(move |Json(body): Json<serde_json::Value>| {
                let (staging, calls, handler, in_flight, max_in_flight, rendezvous) = state.clone();
                async move {
                    let url = body
                        .get("images")
                        .and_then(|images| images.get(0))
                        .and_then(|image| image.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let name = url.rsplit('/').next().unwrap_or_default().to_string();
                    let bytes = tokio::fs::read(staging.join(&name)).await.unwrap_or_default();
                    let pages = pdf_oxide::PdfDocument::from_bytes(bytes.clone())
                        .ok()
                        .and_then(|doc| doc.page_count().ok())
                        .unwrap_or(0);
                    let text = match crate::doc_convert::pdf::pdf_to_text(&bytes) {
                        crate::doc_convert::ConvertOutcome::Text(text) => text,
                        _ => String::new(),
                    };
                    let call = OcrCall { pages, text };

                    let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                    max_in_flight.fetch_max(now, Ordering::SeqCst);
                    calls.lock().unwrap().push(call.clone());

                    // Deterministic proof of parallelism: the first `parties`
                    // requests meet here. A serial pipeline times out instead of
                    // passing.
                    if let Some(rendezvous) = &rendezvous {
                        let _ =
                            tokio::time::timeout(Duration::from_secs(2), rendezvous.wait()).await;
                    }

                    let reply = handler(&call);
                    if !reply.delay.is_zero() {
                        tokio::time::sleep(reply.delay).await;
                    }
                    in_flight.fetch_sub(1, Ordering::SeqCst);

                    let status = reply.status;
                    let body = if status.is_success() {
                        serde_json::json!({ "markdown_result": reply.markdown })
                    } else {
                        serde_json::json!({ "error": "fake glmocr failure" })
                    };
                    (status, Json(body))
                }
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // SAFETY: the env lock is held for the lifetime of this value.
        unsafe {
            std::env::set_var("BLAZER_OCR_FULL_URL", &base_url);
            std::env::set_var("BLAZER_OCR_TMP_DIR", &staging);
            std::env::set_var("BLAZER_OCR_GLMOCR_URL_PREFIX", "file:///fake-ocr");
        }

        Self {
            base_url,
            calls,
            max_in_flight,
            _env: env,
        }
    }

    pub fn calls(&self) -> Vec<OcrCall> {
        self.calls.lock().unwrap().clone()
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    pub fn max_in_flight(&self) -> usize {
        self.max_in_flight.load(Ordering::SeqCst)
    }
}

struct EnvGuard {
    _lock: MutexGuard<'static, ()>,
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn lock() -> Self {
        let lock = crate::test_env::env_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = [
            "BLAZER_OCR_FULL_URL",
            "BLAZER_OCR_TMP_DIR",
            "BLAZER_OCR_GLMOCR_URL_PREFIX",
        ]
        .into_iter()
        .map(|name| (name, std::env::var_os(name)))
        .collect();
        Self {
            _lock: lock,
            previous,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: still under the env lock taken in `lock`.
        unsafe {
            for (name, value) in self.previous.drain(..) {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
}
