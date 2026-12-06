//! Markdown → Word, the reverse of the rest of this module.
//!
//! `docx.rs` reads a Word file an attachment brought in; this writes one the
//! user takes away. It shells out to pandoc rather than emitting OOXML by
//! hand: a real `.docx` is a zip of a dozen XML parts — styles, numbering,
//! theme, font table — and a hand-rolled one is a compatibility warning
//! waiting to happen. ChatGPT's own export is pandoc too; its `docProps/app.xml`
//! carries the same `Microsoft Word 12.0.0` / `Normal.dotm` fingerprint pandoc
//! writes from its reference template.
//!
//! PDF is deliberately NOT here. pandoc reaches PDF through LaTeX, which is a
//! ~2 GB dependency for something the browser's own print dialog already does
//! — and does better, since the user picks the paper size and margins.

use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

/// How long pandoc gets. A long report converts in well under a second; this
/// bound exists so a pathological input cannot pin a worker forever.
const PANDOC_TIMEOUT: Duration = Duration::from_secs(30);

/// Refuse oversize input before spawning anything. A deep-research report runs
/// to a few hundred KB; a megabyte is already far outside that.
const MAX_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;

/// The pandoc binary. `BLAZER_PANDOC_BIN` overrides it, which is how this is
/// tested on a machine that has no system pandoc.
pub fn pandoc_bin() -> String {
    std::env::var("BLAZER_PANDOC_BIN").unwrap_or_else(|_| "pandoc".to_string())
}

/// Whether Word export can work at all, probed once per process.
///
/// Cached because the answer cannot change without restarting the server, and
/// `/api/capabilities` is polled often enough that spawning a process per call
/// would be silly. The web uses this to grey the menu entry out rather than
/// letting the user click into a failure.
pub fn docx_export_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new(pandoc_bin())
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
}

/// Convert Markdown to `.docx` bytes.
///
/// The markdown goes in on stdin, never as an argument — there is no quoting
/// question to get wrong, and no length limit to trip over. `--sandbox` stops
/// the readers and writers touching the filesystem or the network: without it,
/// model-authored markdown containing `![](http://10.0.0.1/…)` would have the
/// server fetch that URL while embedding the image.
pub async fn markdown_to_docx(markdown: &str) -> anyhow::Result<Vec<u8>> {
    // pandoc's docx writer refuses to write binary output to a terminal, and
    // its stdout behaviour across versions is not worth betting on — so it
    // writes to a temp file we then read back.
    let out = tempfile::Builder::new().suffix(".docx").tempfile()?;
    let out_path = out.path().to_path_buf();

    let mut child = tokio::process::Command::new(pandoc_bin())
        .arg("--sandbox")
        .arg("--from=gfm")
        .arg("--to=docx")
        .arg("--output")
        .arg(&out_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    {
        use tokio::io::AsyncWriteExt;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("pandoc stdin unavailable"))?;
        stdin.write_all(markdown.as_bytes()).await?;
        stdin.shutdown().await?;
        // Dropped here: pandoc reads to EOF, so the pipe must close before the
        // wait below, or the two sides deadlock.
    }

    let output = tokio::time::timeout(PANDOC_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("pandoc timed out after {}s", PANDOC_TIMEOUT.as_secs()))??;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!(
            "pandoc failed ({}): {}",
            output.status,
            stderr.trim().chars().take(500).collect::<String>()
        );
    }

    let bytes = tokio::fs::read(&out_path).await?;
    if bytes.is_empty() {
        anyhow::bail!("pandoc produced an empty document");
    }
    Ok(bytes)
}

/// ASCII handle for the downloaded file.
///
/// Accents fold to their base letter instead of being dropped: "evolución"
/// must become `evolucion`, not `evoluci-n`. This mirrors `downloadBaseName`
/// in the web client — and it runs here too because a Content-Disposition
/// header is never built from a client-supplied string unchecked.
pub fn export_base_name(title: &str, fallback: &str) -> String {
    let folded: String = title
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect::<String>()
        .to_lowercase();

    let mut slug = String::new();
    for ch in folded.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            slug.push(ch);
        } else {
            slug.push('-');
        }
    }
    // Collapse runs. A dash is an allowed character, so "a -- b" would keep
    // its own dashes AND gain one per space, giving "a---b".
    let mut collapsed = String::with_capacity(slug.len());
    for ch in slug.chars() {
        if ch == '-' && collapsed.ends_with('-') {
            continue;
        }
        collapsed.push(ch);
    }
    let slug = collapsed.trim_matches('-').to_string();
    if slug.is_empty() {
        fallback.to_string()
    } else {
        slug
    }
}

#[derive(Deserialize)]
pub struct DocxExportRequest {
    pub markdown: String,
    #[serde(default)]
    pub title: Option<String>,
}

pub async fn docx_export_handler(Json(req): Json<DocxExportRequest>) -> Response {
    if !docx_export_available() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "pandoc is not installed on this server" })),
        )
            .into_response();
    }
    if req.markdown.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "markdown is empty" })),
        )
            .into_response();
    }
    if req.markdown.len() > MAX_MARKDOWN_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({ "error": "document too large to convert" })),
        )
            .into_response();
    }

    let bytes = match markdown_to_docx(&req.markdown).await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!("docx export failed: {e}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let filename = format!(
        "{}.docx",
        export_base_name(req.title.as_deref().unwrap_or(""), "informe")
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        )
        // The same builder the file downloads use, so the header of a converted
        // document cannot be the one that carries a name badly.
        .header(
            header::CONTENT_DISPOSITION,
            blazer_common::content_disposition("attachment", &filename),
        )
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Body::from(bytes))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_fold_to_their_base_letter() {
        assert_eq!(
            export_base_name("Origen, historia y evolución de Transformers", "informe"),
            "origen-historia-y-evolucion-de-transformers"
        );
    }

    #[test]
    fn enye_and_cedilla_fold_too() {
        assert_eq!(export_base_name("Año español ç", "x"), "ano-espanol-c");
    }

    #[test]
    fn runs_of_punctuation_collapse_to_one_dash() {
        assert_eq!(export_base_name("¿¡Qué  --  tal!?", "x"), "que-tal");
    }

    #[test]
    fn dots_underscores_and_dashes_survive() {
        assert_eq!(export_base_name("REPORT_C.md — v2", "x"), "report_c.md-v2");
    }

    #[test]
    fn a_title_with_nothing_usable_falls_back() {
        assert_eq!(export_base_name("¿¿¿???", "informe"), "informe");
        assert_eq!(export_base_name("", "informe"), "informe");
    }

    #[test]
    fn the_header_can_never_carry_a_quote_or_newline() {
        // A Content-Disposition is built from this. Anything that could close
        // the quoted string or start a new header line has to be gone.
        let nasty = "a\"b\r\nX-Evil: 1\r\n";
        let slug = export_base_name(nasty, "informe");
        assert!(!slug.contains('"'));
        assert!(!slug.contains('\r'));
        assert!(!slug.contains('\n'));
        assert_eq!(slug, "a-b-x-evil-1");
    }

    /// Runs only where pandoc exists. `BLAZER_PANDOC_BIN` points it at a
    /// downloaded binary on a machine without a system install.
    #[tokio::test]
    async fn pandoc_turns_markdown_into_a_real_docx() {
        if !docx_export_available() {
            eprintln!("skipping: no pandoc on PATH and no BLAZER_PANDOC_BIN");
            return;
        }
        let md = "# Título\n\nTexto con [enlace](https://example.com).\n\n\
                  | A | B |\n|---|---|\n| 1 | 2 |\n\n- uno\n- dos\n";
        let bytes = markdown_to_docx(md).await.expect("conversion succeeds");
        // A docx is a zip: it starts with the local file header magic.
        assert_eq!(&bytes[..2], b"PK", "output is not a zip");
        assert!(bytes.len() > 4000, "suspiciously small docx");
    }
}
