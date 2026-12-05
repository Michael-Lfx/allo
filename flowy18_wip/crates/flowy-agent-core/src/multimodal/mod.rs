//! Lazy multimodal raster image preparation and multi-turn vision windowing.

mod window;

use std::fmt;
use std::io::{self, Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, ExtendedColorType, ImageDecoder, ImageFormat, ImageReader,
    Limits, RgbImage,
};
use rpi_ai::types::{ImageContent, ImageContentType};
use sha2::{Digest, Sha256};

pub(crate) use window::build_user_content_with_images;
pub use window::{
    MAX_IMAGES_PER_TURN, MAX_TOTAL_LIVE_IMAGES, MultimodalWindowBudget,
    RECENT_IMAGE_USER_TURNS, VisionDowngradeReason, apply_multimodal_window,
    is_vision_unsupported_400_error,
};

pub const MAX_IMAGE_RAW_BYTES: u64 = 24 * 1024 * 1024;
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;
pub const MAX_IMAGE_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_IMAGE_LONG_EDGE: u32 = 1_568;
const FALLBACK_IMAGE_LONG_EDGE: u32 = 1_024;
pub const MAX_ENCODED_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const JPEG_QUALITY_LADDER: &[u8] = &[85, 75, 65, 55, 45];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedImage {
    pub content: ImageContent,
    pub width: u32,
    pub height: u32,
    pub encoded_bytes: usize,
    pub sha256: String,
}

#[derive(Debug)]
pub enum MultimodalError {
    UnsupportedMime(String),
    UnsafePath,
    Io(io::Error),
    EmptyFile,
    RawFileTooLarge { bytes: u64, limit: u64 },
    UnsupportedFormat,
    DimensionsExceeded { width: u32, height: u32 },
    PixelCountExceeded { pixels: u64, limit: u64 },
    Decode(String),
    Encode(String),
    EncodedPayloadTooLarge { bytes: usize, limit: usize },
}

impl fmt::Display for MultimodalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedMime(m) => {
                write!(f, "unsupported image MIME: {m}")
            }
            Self::UnsafePath => write!(f, "image path rejected by path guard"),
            Self::Io(e) => write!(f, "image I/O error: {e}"),
            Self::EmptyFile => write!(f, "image file is empty"),
            Self::RawFileTooLarge { bytes, limit } => {
                write!(f, "image {bytes} bytes exceeds {limit} byte limit")
            }
            Self::UnsupportedFormat => write!(f, "unsupported raster format"),
            Self::DimensionsExceeded { width, height } => {
                write!(f, "dimensions {width}x{height} exceed cap")
            }
            Self::PixelCountExceeded { pixels, limit } => {
                write!(f, "pixel count {pixels} exceeds {limit} cap")
            }
            Self::Decode(e) => write!(f, "image decode error: {e}"),
            Self::Encode(e) => write!(f, "image encode error: {e}"),
            Self::EncodedPayloadTooLarge { bytes, limit } => {
                write!(f, "encoded {bytes} bytes exceeds {limit} byte limit")
            }
        }
    }
}

impl std::error::Error for MultimodalError {}

#[must_use]
pub fn normalize_vision_image_mime(
    declared: &str,
    path: Option<&Path>,
) -> Option<&'static str> {
    let base = declared.split(';').next().unwrap_or("").trim();
    if base.eq_ignore_ascii_case("image/png") {
        Some("image/png")
    } else if base.eq_ignore_ascii_case("image/jpeg")
        || base.eq_ignore_ascii_case("image/jpg")
    {
        Some("image/jpeg")
    } else if base.eq_ignore_ascii_case("image/webp") {
        Some("image/webp")
    } else if base.is_empty()
        || base.eq_ignore_ascii_case("application/octet-stream")
    {
        let ext = path?.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("png") {
            Some("image/png")
        } else if ext.eq_ignore_ascii_case("jpg")
            || ext.eq_ignore_ascii_case("jpeg")
        {
            Some("image/jpeg")
        } else if ext.eq_ignore_ascii_case("webp") {
            Some("image/webp")
        } else {
            None
        }
    } else {
        None
    }
}

fn flatten_to_rgb8(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let mut rgb = RgbImage::new(rgba.width(), rgba.height());
    for (dst, src) in rgb.pixels_mut().zip(rgba.pixels()) {
        let a = u16::from(src[3]);
        let inv = 255_u16.saturating_sub(a);
        let ch = |c: u8| {
            u8::try_from((u16::from(c) * a + 255 * inv + 127) / 255)
                .unwrap_or(255)
        };
        *dst = image::Rgb([ch(src[0]), ch(src[1]), ch(src[2])]);
    }
    rgb
}

fn encode_jpeg(
    rgb: &RgbImage,
    quality: u8,
) -> Result<Vec<u8>, MultimodalError> {
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, quality)
        .encode_image(rgb)
        .map_err(|e| MultimodalError::Encode(e.to_string()))?;
    Ok(buf)
}

fn encode_within_budget(
    img: &DynamicImage,
    format: ImageFormat,
    max_bytes: usize,
) -> Result<(&'static str, Vec<u8>, u32, u32), MultimodalError> {
    let (w, h) = (img.width(), img.height());
    match format {
        ImageFormat::Png => {
            let mut buf = Vec::new();
            img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
                .map_err(|e| MultimodalError::Encode(e.to_string()))?;
            if buf.len() <= max_bytes {
                return Ok(("image/png", buf, w, h));
            }
        }
        ImageFormat::WebP => {
            let mut buf = Vec::new();
            let res = if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                WebPEncoder::new_lossless(&mut buf).encode(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    ExtendedColorType::Rgba8,
                )
            } else {
                let rgb = img.to_rgb8();
                WebPEncoder::new_lossless(&mut buf).encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    ExtendedColorType::Rgb8,
                )
            };
            res.map_err(|e| MultimodalError::Encode(e.to_string()))?;
            if buf.len() <= max_bytes {
                return Ok(("image/webp", buf, w, h));
            }
        }
        ImageFormat::Jpeg => {}
        _ => return Err(MultimodalError::UnsupportedFormat),
    }

    let rgb = flatten_to_rgb8(img);
    for &q in JPEG_QUALITY_LADDER {
        let buf = encode_jpeg(&rgb, q)?;
        if buf.len() <= max_bytes {
            return Ok(("image/jpeg", buf, w, h));
        }
    }
    let small = img.resize(
        FALLBACK_IMAGE_LONG_EDGE,
        FALLBACK_IMAGE_LONG_EDGE,
        FilterType::Triangle,
    );
    let buf = encode_jpeg(&flatten_to_rgb8(&small), 45)?;
    if buf.len() <= max_bytes {
        Ok(("image/jpeg", buf, small.width(), small.height()))
    } else {
        Err(MultimodalError::EncodedPayloadTooLarge {
            bytes: buf.len(),
            limit: max_bytes,
        })
    }
}

/// Lazily opens, validates, EXIF-orients, downscales, re-encodes, and
/// base64-encodes one local PNG/JPEG/WebP image in memory.
pub fn prepare_image_content(
    path: &Path,
    declared_mime: &str,
) -> Result<PreparedImage, MultimodalError> {
    if !declared_mime.trim().is_empty()
        && normalize_vision_image_mime(declared_mime, Some(path)).is_none()
    {
        return Err(MultimodalError::UnsupportedMime(declared_mime.to_owned()));
    }
    let pinned = crate::safe_file::open_pinned_absolute(path).map_err(|e| {
        if e.kind() == io::ErrorKind::InvalidInput {
            MultimodalError::UnsafePath
        } else {
            MultimodalError::Io(e)
        }
    })?;
    let len = pinned.file.metadata().map_err(MultimodalError::Io)?.len();
    if len == 0 {
        return Err(MultimodalError::EmptyFile);
    }
    if len > MAX_IMAGE_RAW_BYTES {
        return Err(MultimodalError::RawFileTooLarge {
            bytes: len,
            limit: MAX_IMAGE_RAW_BYTES,
        });
    }

    let mut raw = Vec::new();
    pinned
        .file
        .take(MAX_IMAGE_RAW_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(MultimodalError::Io)?;
    if raw.is_empty() {
        return Err(MultimodalError::EmptyFile);
    }
    let raw_len = u64::try_from(raw.len()).unwrap_or(u64::MAX);
    if raw_len > MAX_IMAGE_RAW_BYTES {
        return Err(MultimodalError::RawFileTooLarge {
            bytes: raw_len,
            limit: MAX_IMAGE_RAW_BYTES,
        });
    }

    let sha256 = format!("{:x}", Sha256::digest(&raw));
    let mut reader = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .map_err(MultimodalError::Io)?;
    let Some(
        format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP),
    ) = reader.format()
    else {
        return Err(MultimodalError::UnsupportedFormat);
    };

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_IMAGE_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let mut dec = reader
        .into_decoder()
        .map_err(|e| MultimodalError::Decode(e.to_string()))?;
    let (w, h) = dec.dimensions();
    if w == 0 || h == 0 || w > MAX_IMAGE_DIMENSION || h > MAX_IMAGE_DIMENSION {
        return Err(MultimodalError::DimensionsExceeded {
            width: w,
            height: h,
        });
    }
    let pixels = u64::from(w).saturating_mul(u64::from(h));
    if pixels > MAX_IMAGE_PIXELS {
        return Err(MultimodalError::PixelCountExceeded {
            pixels,
            limit: MAX_IMAGE_PIXELS,
        });
    }
    if dec.total_bytes() > MAX_IMAGE_DECODE_ALLOC_BYTES {
        return Err(MultimodalError::Decode(format!(
            "decoded buffer {} exceeds {} cap",
            dec.total_bytes(),
            MAX_IMAGE_DECODE_ALLOC_BYTES
        )));
    }
    let orient = dec.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(dec)
        .map_err(|e| MultimodalError::Decode(e.to_string()))?;
    img.apply_orientation(orient);
    if img.width().max(img.height()) > MAX_IMAGE_LONG_EDGE {
        img = img.resize(
            MAX_IMAGE_LONG_EDGE,
            MAX_IMAGE_LONG_EDGE,
            FilterType::Triangle,
        );
    }

    let (mime, encoded, out_w, out_h) =
        encode_within_budget(&img, format, MAX_ENCODED_IMAGE_BYTES)?;
    let encoded_bytes = encoded.len();
    let data = base64::engine::general_purpose::STANDARD.encode(&encoded);
    Ok(PreparedImage {
        content: ImageContent {
            kind: ImageContentType,
            data: Arc::from(data),
            mime_type: mime.to_owned(),
        },
        width: out_w,
        height: out_h,
        encoded_bytes,
        sha256,
    })
}

#[cfg(test)]
mod tests;
