//! Decode a reference image into the bitmap GPUI can paint.

use std::sync::Arc;

use gpui::RenderImage;
use image::Frame;
use image::imageops::FilterType;

const MAX_EDGE: u32 = 512;
const PREVIEW_EDGE: u32 = 1080;

pub fn decode_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    decode_edge(bytes, MAX_EDGE)
}

pub fn decode_preview(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    decode_edge(bytes, PREVIEW_EDGE)
}

fn decode_edge(bytes: &[u8], max_edge: u32) -> Option<Arc<RenderImage>> {
    let mut image = image::load_from_memory(bytes).ok()?;
    if image.width() > max_edge || image.height() > max_edge {
        image = image.resize(max_edge, max_edge, FilterType::Triangle);
    }
    let mut bgra = image.into_rgba8();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(bgra)])))
}
