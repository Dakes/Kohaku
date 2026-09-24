//! Screenshots: header checks before any decoding, memory-safe decoding with limits, the
//! one downscale, lossy WebP, and the job bound (screenshots: Image checks and
//! re-encoding; design §6 Screenshots; change screenshots D2).

pub mod clean;
pub mod encode_webp;
pub mod store;

use std::io::Cursor;
use std::sync::Arc;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Longest side accepted, in pixels.
pub const MAX_SIDE: u32 = 16_384;

/// Most pixels accepted.
pub const MAX_PIXELS: u64 = 24_000_000;

/// Largest decode charge: pixels × bytes per pixel, plus a progressive JPEG's planes.
pub const MAX_CHARGE: u64 = 96 * 1024 * 1024;

/// Longest side stored; larger images are scaled down, smaller never up.
pub const STORED_SIDE: u32 = 2560;

/// Lossy WebP quality.
pub const QUALITY: f32 = 80.0;

/// Images processed at once, each up to about 160 MiB at its peak.
pub const IMAGE_JOBS: usize = 2;

/// Files per report, and the largest file.
pub const MAX_FILES: usize = 3;
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

/// Why an image is refused (422), before or while decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not PNG, JPEG or WebP by its first bytes.
    Format,
    /// Too many pixels, too wide or high, or too costly to decode.
    TooLarge,
    /// A JPEG whose frame type Kohaku does not decode.
    JpegType,
    /// A lossless, animated or compressed-alpha WebP (change screenshots D2).
    WebpType,
    /// The decoder failed: a broken file.
    Broken,
}

impl Refused {
    pub fn message(self) -> &'static str {
        match self {
            Refused::Format => "Screenshots must be PNG, JPEG or WebP images.",
            Refused::TooLarge => {
                "A screenshot is too large: at most 16384 pixels a side and 24 megapixels."
            }
            Refused::JpegType => "This kind of JPEG is not supported; save it as PNG instead.",
            Refused::WebpType => {
                "Lossless, animated or transparent WebP images are not supported; save it as \
                 PNG instead."
            }
            Refused::Broken => "A screenshot could not be read; it may be damaged.",
        }
    }
}

/// What the header says, before any pixel is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub charge: u64,
}

/// The format by magic bytes, only among the three accepted.
fn magic(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::WebP)
    } else {
        None
    }
}

/// Limits on every decoder (design §6 step 3); `max_alloc` bounds the output buffer.
fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_CHARGE);
    limits
}

fn refused(error: &image::ImageError) -> Refused {
    match error {
        image::ImageError::Limits(_) => Refused::TooLarge,
        _ => Refused::Broken,
    }
}

/// An upload rebuilt by [`clean`] and measured, ready to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub header: Header,
    bytes: Vec<u8>,
}

/// Every check that needs no decoding: format, the rebuilt stream, sides, pixels and the
/// decode charge.
pub fn check(upload: &[u8]) -> Result<Checked, Refused> {
    let format = magic(upload).ok_or(Refused::Format)?;
    let cleaned = match format {
        ImageFormat::Png => clean::png(upload)?,
        ImageFormat::Jpeg => clean::jpeg(upload)?,
        _ => clean::webp(upload)?,
    };
    let mut reader = ImageReader::with_format(Cursor::new(cleaned.bytes.as_slice()), format);
    reader.limits(limits());
    let decoder = reader.into_decoder().map_err(|e| refused(&e))?;
    let (width, height) = decoder.dimensions();
    let pixels = u64::from(width) * u64::from(height);
    if width == 0 || height == 0 {
        return Err(Refused::Broken);
    }
    if width > MAX_SIDE || height > MAX_SIDE || pixels > MAX_PIXELS {
        return Err(Refused::TooLarge);
    }
    let bytes_per_pixel = u64::from(decoder.color_type().bytes_per_pixel());
    let charge = pixels * (bytes_per_pixel + cleaned.extra_per_pixel);
    if charge > MAX_CHARGE {
        return Err(Refused::TooLarge);
    }
    drop(decoder);
    Ok(Checked {
        header: Header {
            format,
            width,
            height,
            charge,
        },
        bytes: cleaned.bytes,
    })
}

/// A stored screenshot: WebP bytes and their size in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub width: u32,
    pub height: u32,
    pub webp: Vec<u8>,
}

/// Decodes a checked image with limits (first frame only), scales it down past 2560
/// pixels, and encodes lossy WebP. Blocking: run under an image permit in
/// `spawn_blocking`.
pub fn reencode(checked: &Checked) -> Result<Encoded, Refused> {
    let mut reader =
        ImageReader::with_format(Cursor::new(checked.bytes.as_slice()), checked.header.format);
    reader.limits(limits());
    let decoder = reader.into_decoder().map_err(|e| refused(&e))?;
    // A block, so the full-size image is freed before the RGBA copy and the encoder.
    let image = {
        let full = DynamicImage::from_decoder(decoder).map_err(|_| Refused::Broken)?;
        if full.width().max(full.height()) > STORED_SIDE {
            full.thumbnail(STORED_SIDE, STORED_SIDE)
        } else {
            full
        }
    };
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let webp = encode_webp::lossy(rgba.as_raw(), width, height, QUALITY).ok_or(Refused::Broken)?;
    Ok(Encoded {
        width,
        height,
        webp,
    })
}

/// The image job bound: 2 at once, never waited for.
#[derive(Clone)]
pub struct ImageJobs(Arc<Semaphore>);

impl Default for ImageJobs {
    fn default() -> ImageJobs {
        ImageJobs(Arc::new(Semaphore::new(IMAGE_JOBS)))
    }
}

impl ImageJobs {
    /// A permit, or `None` when both are taken (503 with `Retry-After`).
    pub fn try_take(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.0).try_acquire_owned().ok()
    }
}

/// The policy of a served screenshot: nothing it could contain may run (screenshots:
/// Serving screenshots).
pub const SCREENSHOT_CSP: &str = "default-src 'none'; frame-ancestors 'none'; sandbox";

/// A stored screenshot as a response; the route's `Csp::Screenshot` sets the policy.
pub fn webp_response(bytes: Vec<u8>) -> axum::response::Response {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse;
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"))],
        bytes,
    )
        .into_response()
}

/// Checks and re-encodes one uploaded file under an image permit, off the async threads.
pub async fn process(permit: OwnedSemaphorePermit, bytes: Vec<u8>) -> Result<Encoded, Refused> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let checked = check(&bytes)?;
        // The upload itself is not needed past its rebuilt copy.
        drop(bytes);
        reencode(&checked)
    })
    .await
    .unwrap_or(Err(Refused::Broken))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG header declaring `width` × `height` with `color_type` and bit depth 8 or 16.
    fn png_header(width: u32, height: u32, color_type: u8, depth: u8) -> Vec<u8> {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[depth, color_type, 0, 0, 0]);
        let mut chunk = b"IHDR".to_vec();
        chunk.extend_from_slice(&ihdr);
        let crc = crc32(&chunk);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(&chunk);
        png.extend_from_slice(&crc.to_be_bytes());
        // An empty IDAT: the decoder reads the header up to the first image data.
        for kind in [b"IDAT", b"IEND"] {
            png.extend_from_slice(&0u32.to_be_bytes());
            png.extend_from_slice(kind);
            png.extend_from_slice(&crc32(kind).to_be_bytes());
        }
        png
    }

    fn check_header(bytes: &[u8]) -> Result<Header, Refused> {
        check(bytes).map(|checked| checked.header)
    }

    #[test]
    fn a_header_only_png_is_measured() {
        assert_eq!(
            check_header(&png_header(640, 480, 6, 8)).map(|h| (h.width, h.height, h.charge)),
            Ok((640, 480, 640 * 480 * 4))
        );
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn headers_are_refused_before_decoding() {
        // 8000×5000 RGBA16: 40 MP.
        assert_eq!(
            check_header(&png_header(8000, 5000, 6, 16)),
            Err(Refused::TooLarge)
        );
        // 4000×4000 RGBA16: 16 MP, but 128 MB to decode.
        assert_eq!(
            check_header(&png_header(4000, 4000, 6, 16)),
            Err(Refused::TooLarge)
        );
        assert_eq!(
            check_header(&png_header(16_384, 16_384, 2, 8)),
            Err(Refused::TooLarge)
        );
        assert_eq!(
            check_header(&png_header(16_385, 10, 2, 8)),
            Err(Refused::TooLarge)
        );
        // 24 MP RGBA8 is within every limit.
        assert!(check_header(&png_header(6000, 4000, 6, 8)).is_ok());
    }

    #[test]
    fn magic_bytes() {
        assert_eq!(magic(b"GIF89a....."), None);
        assert_eq!(magic(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::WebP));
        assert_eq!(magic(b"RIFF\0\0\0\0WAVEfmt "), None);
    }
}
