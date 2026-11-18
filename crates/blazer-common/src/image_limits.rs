//! Limits for images that travel to a provider.
//!
//! Images ride base64-encoded inside the HTTP body and contribute no context
//! tokens, so a request can be small by every token count and still be refused
//! with a 413 because the body is heavy. This module keeps both kinds of size
//! bounded BEFORE the request leaves: each image is capped by side and bytes,
//! and a whole request is capped by total image bytes and count.
//!
//! All three provider dialects go through `crate::llm::image_base64`, so
//! resizing lives behind that one function and cannot be forgotten by a
//! dialect.

use crate::llm::ImageAttachment;

/// Longest side an image may have once prepared. Providers downscale anything
/// larger anyway; doing it here keeps the body (and the bill) down.
pub const MAX_IMAGE_SIDE: u32 = 1568;

/// Heaviest prepared image, in bytes of decoded file data (before base64).
pub const MAX_IMAGE_BYTES: usize = 1024 * 1024;

/// Default total image bytes per request, before base64. The 2026-11-11 case
/// was a handful of ~0.8 MB screenshots; 8 MB holds ten of those, and the
/// per-provider `maxRequestImageBytes` setting overrides it.
pub const DEFAULT_REQUEST_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// Default number of images attached to one request.
pub const DEFAULT_REQUEST_IMAGES: usize = 8;

/// The retry ladder never goes below this: one image, 512 KB.
pub const FLOOR_REQUEST_IMAGE_BYTES: u64 = 512 * 1024;
pub const FLOOR_REQUEST_IMAGES: usize = 1;

const JPEG_QUALITY: u8 = 85;

/// How much image data one request may carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageRequestLimits {
    /// Total prepared bytes of all images in the request.
    pub max_bytes: u64,
    /// How many images may travel at all.
    pub max_images: usize,
}

impl Default for ImageRequestLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_REQUEST_IMAGE_BYTES,
            max_images: DEFAULT_REQUEST_IMAGES,
        }
    }
}

impl ImageRequestLimits {
    /// The next rung of the retry ladder: half the bytes and half the images,
    /// never below one image / 512 KB. `None` means the ladder is exhausted.
    pub fn halved(self) -> Option<Self> {
        let at_bytes_floor = self.max_bytes <= FLOOR_REQUEST_IMAGE_BYTES;
        let at_images_floor = self.max_images <= FLOOR_REQUEST_IMAGES;
        if at_bytes_floor && at_images_floor {
            return None;
        }
        Some(Self {
            max_bytes: (self.max_bytes / 2).max(FLOOR_REQUEST_IMAGE_BYTES),
            max_images: (self.max_images / 2)
                .max(FLOOR_REQUEST_IMAGES)
                .min(self.max_images),
        })
    }

    pub fn megabytes(&self) -> f64 {
        self.max_bytes as f64 / (1024.0 * 1024.0)
    }
}

/// Size of an image after preparation, plus the bytes themselves.
#[derive(Clone, Debug)]
pub struct PreparedImage {
    pub mime: String,
    pub bytes: Vec<u8>,
    /// Size on disk / in the data URI before resizing. Used in notes so a
    /// person recognises the file they attached, not the smaller derivative.
    pub original_bytes: u64,
}

impl PreparedImage {
    pub fn prepared_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }
}

/// Reduce one image so it fits the per-image limits, without ever upscaling.
///
/// PNG stays PNG when the resized version fits; otherwise it is recompressed
/// as JPEG at quality 85. An image that still does not fit is refused rather
/// than sent and rejected by the provider.
pub fn prepare_image(mime: &str, original: Vec<u8>) -> Result<PreparedImage, String> {
    let original_len = original.len();
    let resizable = matches!(mime, "image/png" | "image/jpeg");
    if !resizable {
        return if original_len <= MAX_IMAGE_BYTES {
            Ok(PreparedImage {
                mime: mime.to_string(),
                bytes: original,
                original_bytes: original_len as u64,
            })
        } else {
            Err(format!(
                "{} is larger than the {} MB per-image limit and its format cannot be resized",
                human_bytes(original_len as u64),
                MAX_IMAGE_BYTES / (1024 * 1024)
            ))
        };
    }

    let format = if mime == "image/jpeg" {
        image::ImageFormat::Jpeg
    } else {
        image::ImageFormat::Png
    };
    // Dimensions first, without decoding the pixels: most screenshots already
    // fit and must be returned byte-for-byte, and decoding every image on
    // every request is wasted CPU.
    let dimensions = image::ImageReader::new(std::io::Cursor::new(&original))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    let Some((width, height)) = dimensions else {
        // A file under the limit that the decoder cannot open is left for the
        // provider to judge, exactly as before this module existed. `sniff_
        // image_mime` already rejects the broken cases that actually happen
        // (empty, truncated, HTML saved as .png); this keeps the change from
        // turning a merely unusual image into a dropped attachment.
        if original_len <= MAX_IMAGE_BYTES {
            return Ok(PreparedImage {
                mime: mime.to_string(),
                bytes: original,
                original_bytes: original_len as u64,
            });
        }
        return Err("it could not be decoded for resizing".to_string());
    };
    let longest = width.max(height);
    let needs_resize = longest > MAX_IMAGE_SIDE;
    if !needs_resize && original_len <= MAX_IMAGE_BYTES {
        return Ok(PreparedImage {
            mime: mime.to_string(),
            bytes: original,
            original_bytes: original_len as u64,
        });
    }

    let decoded = image::load_from_memory_with_format(&original, format)
        .map_err(|e| format!("it could not be decoded for resizing ({e})"))?;

    let resized = if needs_resize {
        let scale = MAX_IMAGE_SIDE as f64 / longest as f64;
        let new_width = ((width as f64 * scale).round() as u32).max(1);
        let new_height = ((height as f64 * scale).round() as u32).max(1);
        // Triangle is the cheapest filter that does not alias badly on text
        // screenshots; Lanczos3 is sharper but several times slower, and this
        // runs on every image of every request.
        decoded.resize(new_width, new_height, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };

    // Source format first: a resized PNG that still fits stays lossless. A JPEG
    // source is never turned into PNG (that would usually grow it).
    if mime == "image/png" {
        if let Ok(bytes) = encode_png(&resized) {
            if bytes.len() <= MAX_IMAGE_BYTES {
                return Ok(PreparedImage {
                    mime: "image/png".into(),
                    bytes,
                    original_bytes: original_len as u64,
                });
            }
        }
    }
    if let Ok(bytes) = encode_jpeg(&resized) {
        if bytes.len() <= MAX_IMAGE_BYTES {
            return Ok(PreparedImage {
                mime: "image/jpeg".into(),
                bytes,
                original_bytes: original_len as u64,
            });
        }
    }
    Err(format!(
        "it is still larger than the {} MB per-image limit after resizing and recompressing (original {})",
        MAX_IMAGE_BYTES / (1024 * 1024),
        human_bytes(original_len as u64)
    ))
}

fn encode_png(image: &image::DynamicImage) -> Result<Vec<u8>, image::ImageError> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png)?;
    Ok(out.into_inner())
}

fn encode_jpeg(image: &image::DynamicImage) -> Result<Vec<u8>, image::ImageError> {
    let mut out = Vec::new();
    let rgb = image.to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    encoder.encode_image(&image::DynamicImage::ImageRgb8(rgb))?;
    Ok(out)
}

/// The pixel size of an image on disk, read from its header without decoding
/// the pixels. `None` when the file is not there or its format does not say.
///
/// The note that tells the model where an attachment lives names this size, so
/// the model can tell a screenshot it should crop from a small icon.
pub fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// The note that replaces an image which does not travel.
pub fn image_not_attached_note(img: &ImageAttachment, original_bytes: u64, reason: &str) -> String {
    let label = if img.path.starts_with("data:") {
        "inline image"
    } else {
        img.path.as_str()
    };
    format!(
        "[Image '{label}' ({}) is no longer attached: {reason}]",
        human_bytes(original_bytes)
    )
}

pub fn human_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// What one request had to leave out, for the log and the error shown to the
/// person when even the floor of the ladder is refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrimmedImages {
    /// Prepared bytes of the images that still travel.
    pub kept_bytes: u64,
    pub kept_count: usize,
    /// (path or "inline image", original bytes) for every image that travels.
    pub kept: Vec<(String, u64)>,
    /// (path or "inline image", original bytes) for every image removed.
    pub dropped: Vec<(String, u64)>,
}

impl TrimmedImages {
    pub fn dropped_image_count(&self) -> usize {
        self.dropped.len()
    }
}

/// Drop the OLDEST images until the request fits `limits`, turning each one
/// into a text note with its path and size.
///
/// Only attachments are touched. The conversation's text is never trimmed by
/// this path: a 413 caused by bytes is not a reason to lose a single message,
/// and the newest image survives as long as it fits on its own.
pub fn trim_images_to_limits(
    messages: &mut [crate::llm::ChatMessage],
    limits: ImageRequestLimits,
) -> TrimmedImages {
    #[derive(Clone)]
    struct Candidate {
        path: String,
        original_bytes: u64,
        prepared_bytes: u64,
    }

    let mut report = TrimmedImages::default();
    // One list per message, in the message's own image order (oldest first
    // across the conversation). `None` marks an attachment that preparation
    // already refused and whose note goes out unconditionally.
    let mut per_message: Vec<Vec<Option<Candidate>>> = Vec::with_capacity(messages.len());
    let mut broken_notes: Vec<Vec<(usize, String)>> = vec![Vec::new(); messages.len()];

    for (message_index, message) in messages.iter().enumerate() {
        let mut row = Vec::with_capacity(message.images.len());
        for (image_index, image) in message.images.iter().enumerate() {
            if crate::llm::MediaKind::of(&image.mime_type).is_some() {
                row.push(None);
                continue;
            }
            match crate::llm::prepared_image_bytes(image) {
                Ok(prepared) => row.push(Some(Candidate {
                    path: image_label(image),
                    original_bytes: prepared.original_bytes,
                    prepared_bytes: prepared.prepared_bytes(),
                })),
                Err(note) => {
                    broken_notes[message_index].push((image_index, note));
                    report.dropped.push((image_label(image), 0));
                    row.push(None);
                }
            }
        }
        per_message.push(row);
    }

    // Decide which candidates travel. Walk oldest first; the newest image
    // survives whenever it fits on its own.
    let flat: Vec<(usize, usize)> = per_message
        .iter()
        .enumerate()
        .flat_map(|(message, row)| {
            (0..row.len())
                .filter(|image| row[*image].is_some())
                .map(move |image| (message, image))
        })
        .collect();
    let mut keep: std::collections::HashSet<(usize, usize)> = flat.iter().copied().collect();
    let mut kept_bytes: u64 = flat
        .iter()
        .filter_map(|(message, image)| {
            per_message[*message][*image]
                .as_ref()
                .map(|candidate| candidate.prepared_bytes)
        })
        .sum();
    for (message, image) in &flat {
        if keep.len() <= limits.max_images && kept_bytes <= limits.max_bytes {
            break;
        }
        if keep.remove(&(*message, *image)) {
            kept_bytes = kept_bytes.saturating_sub(
                per_message[*message][*image]
                    .as_ref()
                    .map(|candidate| candidate.prepared_bytes)
                    .unwrap_or(0),
            );
        }
    }

    for (message_index, message) in messages.iter_mut().enumerate() {
        let mut kept_images = Vec::with_capacity(message.images.len());
        let mut notes: Vec<(usize, String)> = Vec::new();
        for (image_index, image) in std::mem::take(&mut message.images)
            .into_iter()
            .enumerate()
        {
            if crate::llm::MediaKind::of(&image.mime_type).is_some() {
                kept_images.push(image);
                continue;
            }
            if let Some((_, note)) = broken_notes[message_index]
                .iter()
                .find(|(index, _)| *index == image_index)
            {
                notes.push((image_index, note.clone()));
                continue;
            }
            let Some(candidate) = per_message[message_index]
                .get(image_index)
                .and_then(|entry| entry.as_ref())
            else {
                kept_images.push(image);
                continue;
            };
            if keep.contains(&(message_index, image_index)) {
                report
                    .kept
                    .push((candidate.path.clone(), candidate.original_bytes));
                kept_images.push(image);
            } else {
                notes.push((
                    image_index,
                    image_not_attached_note_for_path(
                        &candidate.path,
                        candidate.original_bytes,
                        &format!(
                            "this request is limited to {} of images ({} image{} maximum) so it fits the provider",
                            human_bytes(limits.max_bytes),
                            limits.max_images,
                            if limits.max_images == 1 { "" } else { "s" }
                        ),
                    ),
                ));
                report
                    .dropped
                    .push((candidate.path.clone(), candidate.original_bytes));
            }
        }
        message.images = kept_images;
        notes.sort_by_key(|(index, _)| *index);
        for (_, note) in notes {
            push_note(&mut message.content, &note);
        }
    }

    report.kept_bytes = kept_bytes;
    report.kept_count = keep.len();
    report
}

fn image_label(image: &crate::llm::ImageAttachment) -> String {
    if image.path.starts_with("data:") {
        "inline image".to_string()
    } else {
        image.path.clone()
    }
}

fn image_not_attached_note_for_path(path: &str, original_bytes: u64, reason: &str) -> String {
    format!(
        "[Image '{path}' ({}) is no longer attached: {reason}]",
        human_bytes(original_bytes)
    )
}

fn push_note(content: &mut String, note: &str) {
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(note);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn noisy_png(width: u32, height: u32) -> Vec<u8> {
        // Deterministic, photo-like content: smooth waves with enough
        // per-pixel change that PNG cannot pack the file under a megabyte,
        // while JPEG's DCT handles it easily. This is the real shape of a
        // screenshot: big on disk, reducible.
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            let (x, y) = (x as f64, y as f64);
            let r = 128.0 + 60.0 * (x / 37.0).sin() + 40.0 * (y / 29.0).cos();
            let g = 128.0 + 50.0 * ((x + y) / 43.0).sin() + 30.0 * (y / 61.0).cos();
            let b = 128.0 + 70.0 * ((x - y) / 53.0).sin() + 20.0 * (x / 17.0).cos();
            *pixel = image::Rgb([r as u8, g as u8, b as u8]);
        }
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn dimensions(bytes: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(bytes).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn an_image_on_disk_reports_the_size_it_was_saved_at() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("esquema.png");
        std::fs::write(&path, noisy_png(320, 48)).unwrap();

        assert_eq!(image_dimensions(&path), Some((320, 48)));
    }

    #[test]
    fn a_file_that_is_not_an_image_has_no_size() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notas.txt");
        std::fs::write(&text, b"no soy una imagen").unwrap();

        assert_eq!(image_dimensions(&text), None);
        assert_eq!(image_dimensions(&dir.path().join("no-existe.png")), None);
    }

    #[test]
    fn a_huge_image_comes_out_within_both_limits() {
        for (width, height) in [(1900, 1700), (1700, 1900)] {
            let original = noisy_png(width, height);
            assert!(
                original.len() > MAX_IMAGE_BYTES,
                "fixture must be over the per-image limit, got {} bytes",
                original.len()
            );
            let prepared = prepare_image("image/png", original).unwrap();
            assert!(prepared.bytes.len() <= MAX_IMAGE_BYTES);
            let (got_width, got_height) = dimensions(&prepared.bytes);
            assert!(got_width.max(got_height) <= MAX_IMAGE_SIDE);
            let expected_short = height.min(width) * MAX_IMAGE_SIDE / width.max(height);
            assert!(
                got_width.min(got_height).abs_diff(expected_short) <= 1,
                "proportional resize expected ~{expected_short}, got {}",
                got_width.min(got_height)
            );
        }
    }

    #[test]
    fn a_small_image_is_not_upscaled() {
        let original = noisy_png(120, 80);
        let prepared = prepare_image("image/png", original.clone()).unwrap();
        assert_eq!(prepared.bytes, original, "nothing to do must be a no-op");
        assert_eq!(dimensions(&prepared.bytes), (120, 80));
    }

    #[test]
    fn the_retry_ladder_ends_at_one_image_and_half_a_megabyte() {
        let start = ImageRequestLimits::default();
        let mut current = start;
        let mut steps = 0;
        while let Some(next) = current.halved() {
            current = next;
            steps += 1;
            assert!(steps < 20, "ladder must terminate");
        }
        assert_eq!(current.max_images, 1);
        assert_eq!(current.max_bytes, FLOOR_REQUEST_IMAGE_BYTES);
    }

    #[test]
    fn only_the_oldest_images_are_turned_into_notes() {
        const TINY_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82";
        let dir = tempfile::tempdir().unwrap();
        let mut messages = vec![crate::llm::ChatMessage::text("user", "texto intacto")];
        for name in ["vieja.png", "media.png", "nueva.png"] {
            let path = dir.path().join(name);
            std::fs::write(&path, TINY_PNG).unwrap();
            messages.push(crate::llm::ChatMessage::with_images(
                "user",
                format!("pregunta {name}"),
                vec![crate::llm::ImageAttachment::from_path(
                    path.to_string_lossy().into_owned(),
                )],
            ));
        }

        let report = trim_images_to_limits(
            &mut messages,
            ImageRequestLimits {
                // Two tiny files do not fit (24 > 20), one does.
                max_bytes: 20,
                max_images: 8,
            },
        );

        assert_eq!(messages.len(), 4, "no message may be removed");
        assert_eq!(messages[0].content, "texto intacto");
        assert_eq!(report.dropped_image_count(), 2);
        assert_eq!(
            report.dropped[0].0,
            dir.path().join("vieja.png").to_string_lossy()
        );
        assert!(messages[1].content.contains("no longer attached"));
        assert!(messages[1].content.contains("vieja.png"));
        assert!(messages[1].images.is_empty());
        assert!(messages[2].content.contains("no longer attached"));
        assert!(messages[2].images.is_empty());
        assert_eq!(messages[3].images.len(), 1, "the newest image survives");
        assert!(messages[3].content.contains("pregunta nueva.png"));
        assert_eq!(report.kept_count, 1);
    }

    #[test]
    fn a_request_over_the_image_count_keeps_the_newest() {
        const TINY_PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\0IEND\xaeB`\x82";
        let dir = tempfile::tempdir().unwrap();
        let mut messages = Vec::new();
        for name in ["a.png", "b.png"] {
            let path = dir.path().join(name);
            std::fs::write(&path, TINY_PNG).unwrap();
            messages.push(crate::llm::ChatMessage::with_images(
                "user",
                name,
                vec![crate::llm::ImageAttachment::from_path(
                    path.to_string_lossy().into_owned(),
                )],
            ));
        }
        trim_images_to_limits(
            &mut messages,
            ImageRequestLimits {
                max_bytes: DEFAULT_REQUEST_IMAGE_BYTES,
                max_images: 1,
            },
        );
        assert!(messages[0].images.is_empty());
        assert_eq!(messages[1].images.len(), 1);
    }
}
