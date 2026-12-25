//! The images of a prompt, made fit for an agent CLI that takes them inline.
//!
//! Core hands images by path with no size limit, the way an ACP client sends
//! them. The CLIs take them as base64 blocks, and the whole prompt is one line
//! to the CLI under Core's 16 MiB write limit. The bounds are the Messages
//! API's, the tightest of the providers behind the CLIs: at most 5 MB in
//! base64 and 8000 pixels on a side, or 2000 when a request has more than 20
//! images. An image within them goes as it is. A larger one is scaled down
//! and encoded again instead of refused: that API scales an image down to
//! 1568 pixels on its long edge anyway, so the model sees what it would have
//! seen.

use std::io::Cursor;

use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageError, ImageFormat, ImageReader};

/// Bytes of one image the Messages API takes: 5 MB in base64.
const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024 + 768 * 1024;
/// Bytes of all images of one prompt, so that in base64 they keep the line to
/// the CLI under Core's 16 MiB write limit with room for the text.
const MAX_PROMPT_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// Pixels on the long edge the Messages API takes.
const MAX_EDGE: u32 = 8000;
/// Pixels on the long edge it takes when a request has more than
/// [`MANY_IMAGES`] images.
const MAX_EDGE_OF_MANY: u32 = 2000;
const MANY_IMAGES: usize = 20;
/// The long edge a scaled image starts from, the one the API scales to.
const SCALED_EDGE: u32 = 1568;
/// The smallest long edge an image is scaled to.
const MIN_EDGE: u32 = 64;
const JPEG_QUALITY: u8 = 85;

/// What each image of one prompt may take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    bytes: usize,
    edge: u32,
}

impl Limits {
    /// The limits of each image of a prompt with `count` images.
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

/// An image as the CLI takes it.
#[derive(Debug, PartialEq, Eq)]
pub struct Prepared {
    /// The media type of `data`.
    pub media_type: String,
    /// The image's bytes in base64.
    pub data: String,
    /// Whether the image was scaled down to fit.
    pub scaled: bool,
}

/// Why an image cannot go to the CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// The file is gone, empty, or not an image this plugin decodes.
    Unreadable,
    /// The image has more pixels than the decoder's memory bound takes, or is
    /// too large even at the smallest edge.
    TooLarge,
}

/// The image in `bytes`, of the type Core read from them, made fit for
/// `limits`.
pub fn prepare(bytes: &[u8], media_type: &str, limits: Limits) -> Result<Prepared, Unusable> {
    if bytes.is_empty() {
        return Err(Unusable::Unreadable);
    }
    let fits = bytes.len() <= limits.bytes
        && dimensions(bytes).is_some_and(|(width, height)| width.max(height) <= limits.edge);
    if fits {
        return Ok(Prepared {
            media_type: media_type.to_string(),
            data: base64(bytes),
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
                data: base64(&encoded),
                scaled: true,
            });
        }
        if edge <= MIN_EDGE {
            return Err(Unusable::TooLarge);
        }
        edge = (edge * 3 / 4).max(MIN_EDGE);
    }
}

/// The width and height the image's header gives, without decoding it.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// The image encoded again: PNG when it has transparency, JPEG otherwise.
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

fn base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;

    /// Pixels that do not compress, from a fixed seed.
    fn noise(width: u32, height: u32) -> RgbImage {
        let mut state = 0x2545_f491_u32;
        RgbImage::from_fn(width, height, |_, _| {
            let mut next = || {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            };
            Rgb([next(), next(), next()])
        })
    }

    fn png(image: &DynamicImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("encode a PNG");
        bytes
    }

    fn decoded(prepared: &Prepared) -> DynamicImage {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&prepared.data)
            .expect("base64");
        image::load_from_memory(&bytes).expect("an image")
    }

    #[test]
    fn an_image_within_the_limits_goes_as_it_is() {
        let bytes = png(&DynamicImage::ImageRgb8(noise(40, 30)));
        let prepared = prepare(&bytes, "image/png", Limits::of(1)).expect("prepared");
        assert_eq!(
            prepared,
            Prepared {
                media_type: "image/png".to_string(),
                data: base64(&bytes),
                scaled: false,
            }
        );
    }

    #[test]
    fn a_large_image_is_scaled_down_instead_of_refused() {
        // Too many bytes: scaled until it fits, an opaque image as JPEG.
        let bytes = png(&DynamicImage::ImageRgb8(noise(400, 300)));
        let limits = Limits {
            bytes: 20 * 1024,
            edge: MAX_EDGE,
        };
        assert!(bytes.len() > limits.bytes);
        let prepared = prepare(&bytes, "image/png", limits).expect("prepared");
        assert!(prepared.scaled);
        assert_eq!(prepared.media_type, "image/jpeg");
        let data = base64::engine::general_purpose::STANDARD
            .decode(&prepared.data)
            .expect("base64");
        assert!(data.len() <= limits.bytes);
        let image = decoded(&prepared);
        assert!(image.width() < 400);
        // The aspect ratio stays.
        assert_eq!(image.width() * 3, image.height() * 4);

        // Too wide: scaled to the edge the API scales to; transparency stays PNG.
        let wide = DynamicImage::ImageRgba8(RgbaImage::from_pixel(9000, 4, Rgba([9, 9, 9, 128])));
        let prepared = prepare(&png(&wide), "image/png", Limits::of(1)).expect("prepared");
        assert!(prepared.scaled);
        assert_eq!(prepared.media_type, "image/png");
        assert_eq!(decoded(&prepared).width(), SCALED_EDGE);
    }

    #[test]
    fn the_images_of_one_prompt_share_the_line() {
        assert_eq!(
            Limits::of(1),
            Limits {
                bytes: MAX_IMAGE_BYTES,
                edge: MAX_EDGE
            }
        );
        assert_eq!(
            Limits::of(4),
            Limits {
                bytes: MAX_PROMPT_IMAGE_BYTES / 4,
                edge: MAX_EDGE
            }
        );
        assert_eq!(Limits::of(21).edge, MAX_EDGE_OF_MANY);
        // 64 images in base64 still fit one line under 16 MiB.
        assert!(Limits::of(64).bytes * 64 * 4 / 3 < 15 * 1024 * 1024);
    }

    #[test]
    fn an_empty_or_broken_file_cannot_go() {
        assert_eq!(
            prepare(b"", "image/png", Limits::of(1)),
            Err(Unusable::Unreadable)
        );
        // A broken image would fail the CLI's whole request, so it never goes.
        let broken = [b"\x89PNG\r\n\x1a\n".as_slice(), &[0u8; 64]].concat();
        assert_eq!(
            prepare(&broken, "image/png", Limits::of(1)),
            Err(Unusable::Unreadable)
        );
    }
}
