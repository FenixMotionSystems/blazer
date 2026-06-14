//! Shared screenshot post-processing for the browser and computer-use tools.
//!
//! Vision models charge tokens by image *patches*, not file bytes: the screenshot
//! is decoded to raw pixels and split into fixed-size patches (Qwen3.x uses 28×28
//! px, ≈1 visual token each). Sending more pixels than the model's processor keeps
//! is wasted — it downsamples to its `max_pixels` cap regardless. So we cap every
//! screenshot to a pixel budget tuned for that cap before handing it to the model.
//!
//! File size (MB) is irrelevant to token cost — a 1 MB and a 50 KB PNG of the same
//! resolution cost identical tokens. MB only matters when an image is (wrongly)
//! embedded as base64 *text*, where every character becomes a text token.

use std::io::Cursor;

/// Qwen3.x vision patch size in pixels (28×28 px ≈ 1 visual token).
const PATCH: u32 = 28;

/// Patch budget per screenshot. Qwen's default processor caps at ~1280 patches
/// (≈1 MP → ~1280 visual tokens). We match it so we send exactly what the model
/// will keep. If you raise the model's `max_pixels`, raise this together with it.
const SCREENSHOT_MAX_PATCHES: u32 = 1280;

/// Resulting pixel budget (~1,003,520 px ≈ 1 MP). Tuned for the local Qwen3.x setup.
pub const MAX_SCREENSHOT_PIXELS: u32 = SCREENSHOT_MAX_PATCHES * PATCH * PATCH;

/// Decode an image, downscale it (preserving aspect ratio) so its total pixel
/// count fits within `max_pixels`, and re-encode as PNG.
///
/// PNG is lossless, so UI text stays crisp (unlike JPEG, which smears small text
/// the model needs to read), and screenshots — mostly flat color — still compress
/// small. Images already within budget are re-encoded as-is, not upscaled.
///
/// Returns the encoded PNG bytes and the final `(width, height)`.
pub fn downscale_to_pixel_budget(
    image_bytes: &[u8],
    max_pixels: u32,
) -> anyhow::Result<(Vec<u8>, u32, u32)> {
    use image::ImageReader;

    // Guard against decompression bombs: a tiny file can declare enormous
    // dimensions and OOM during decode (this runs server-side on attachment/repo
    // images too). Cap the decode allocation and the declared dimensions; a
    // legitimate large photo/screenshot stays well under this and is then
    // downscaled to the pixel budget below.
    let mut reader = ImageReader::new(Cursor::new(image_bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits.max_image_width = Some(50_000);
    limits.max_image_height = Some(50_000);
    reader.limits(limits);
    let img = reader.decode()?;

    let (w, h) = (img.width(), img.height());
    let pixels = w as u64 * h as u64;

    let img = if pixels > max_pixels as u64 {
        // scale each side by sqrt(budget / pixels); floor so we never exceed the
        // budget (rounding up both sides could tip just over and force the model to
        // downsample a second time).
        let scale = (max_pixels as f64 / pixels as f64).sqrt();
        let nw = ((w as f64 * scale).floor() as u32).max(1);
        let nh = ((h as f64 * scale).floor() as u32).max(1);
        img.resize(nw, nh, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };

    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)?;
    Ok((out, img.width(), img.height()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_png(w: u32, h: u32) -> Vec<u8> {
        let buf = image::RgbImage::from_pixel(w, h, image::Rgb([20, 40, 80]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(buf)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn oversized_is_capped_to_budget() {
        let png = solid_png(4000, 3000); // 12 MP, well over the ~1 MP budget
        let (_, w, h) = downscale_to_pixel_budget(&png, MAX_SCREENSHOT_PIXELS).unwrap();
        assert!(
            (w as u64 * h as u64) <= MAX_SCREENSHOT_PIXELS as u64,
            "capped pixels {} should be within budget {}",
            w as u64 * h as u64,
            MAX_SCREENSHOT_PIXELS
        );
        // aspect ratio preserved (4:3) within rounding tolerance
        assert!((w as f64 / h as f64 - 4.0 / 3.0).abs() < 0.02);
    }

    #[test]
    fn small_image_is_not_upscaled() {
        let png = solid_png(320, 240);
        let (_, w, h) = downscale_to_pixel_budget(&png, MAX_SCREENSHOT_PIXELS).unwrap();
        assert_eq!((w, h), (320, 240));
    }
}
