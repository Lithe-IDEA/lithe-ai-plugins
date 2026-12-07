//! Prompt images encoded for ACP inline image content blocks.
//!
//! Core hands images by path with no size limit. ACP carries images inline as
//! base64 `image` blocks inside one JSON-RPC line under Core's 16 MiB write
//! limit. An image within the bounds goes as-is; a larger one is scaled down
//! and re-encoded instead of rejected.

use std::io::Cursor;

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageError, ImageFormat, ImageReader};

/// Max raw bytes per image (~3.75 MiB raw -> ~5 MiB base64).
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024 + 768 * 1024;
/// Max total raw bytes across all images in one prompt (~13.3 MiB base64 < 16 MiB).
const MAX_PROMPT_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Max pixels on the long edge.
const MAX_EDGE: u32 = 8000;
const MAX_EDGE_OF_MANY: u32 = 2000;
const MANY_IMAGES: usize = 20;
const SCALED_EDGE: u32 = 1568;
const MIN_EDGE: u32 = 64;
const JPEG_QUALITY: u8 = 85;

/// Per-image byte and dimension limits for one prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    bytes: usize,
    edge: u32,
}

impl Limits {
    pub fn of(count: usize) -> Self {
        Self {
            bytes: MAX_IMAGE_BYTES.min(MAX_PROMPT_IMAGE_BYTES / count.max(1)),
            edge: if count > MANY_IMAGES {
                MAX_EDGE_OF_MANY
            } else {
                MAX_EDGE
            },
        }
    }
}

/// An image ready for an ACP `image` content block.
#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    pub media_type: String,
    pub data: String,
    pub scaled: bool,
}

/// Why an image could not be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    Unreadable,
    TooLarge,
}

pub fn prepare(bytes: &[u8], media_type: &str, limits: Limits) -> Result<Prepared, Unusable> {
    if bytes.is_empty() {
        return Err(Unusable::Unreadable);
    }
    let fits = bytes.len() <= limits.bytes
        && dimensions(bytes).is_some_and(|(width, height)| width.max(height) <= limits.edge);
    if fits {
        return Ok(Prepared {
            media_type: media_type.to_string(),
            data: encode_base64(bytes),
            scaled: false,
        });
    }
    let image = image::load_from_memory(bytes).map_err(|error| match error {
        ImageError::Limits(_) => Unusable::TooLarge,
        _ => Unusable::Unreadable,
    })?;
    let mut edge = image
        .width()
        .max(image.height())
        .min(SCALED_EDGE)
        .min(limits.edge)
        .max(1);
    loop {
        let (media_type, encoded) = encode(&image.resize(edge, edge, FilterType::Triangle))?;
        if encoded.len() <= limits.bytes {
            return Ok(Prepared {
                media_type: media_type.to_string(),
                data: encode_base64(&encoded),
                scaled: true,
            });
        }
        if edge <= MIN_EDGE {
            return Err(Unusable::TooLarge);
        }
        edge = (edge * 3 / 4).max(MIN_EDGE);
    }
}

fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

fn encode(image: &DynamicImage) -> Result<(&'static str, Vec<u8>), Unusable> {
    let mut encoded = Vec::new();
    if image.color().has_alpha() {
        image
            .write_to(&mut Cursor::new(&mut encoded), ImageFormat::Png)
            .map_err(|_| Unusable::Unreadable)?;
        Ok(("image/png", encoded))
    } else {
        JpegEncoder::new_with_quality(&mut encoded, JPEG_QUALITY)
            .encode_image(&image.to_rgb8())
            .map_err(|_| Unusable::Unreadable)?;
        Ok(("image/jpeg", encoded))
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn small_png_passes_through_and_empty_fails() {
        assert_eq!(
            prepare(b"", "image/png", Limits::of(1)),
            Err(Unusable::Unreadable)
        );
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(16, 16, Rgb([10, 20, 30])));
        let mut bytes = Vec::new();
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("png");
        let prepared = prepare(&bytes, "image/png", Limits::of(1)).expect("prepared");
        assert!(!prepared.scaled);
        assert_eq!(prepared.media_type, "image/png");
    }
}
