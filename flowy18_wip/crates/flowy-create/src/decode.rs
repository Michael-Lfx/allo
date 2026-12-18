//! Decode a reference image into the bitmap GPUI can paint.

use std::sync::Arc;

use gpui::RenderImage;
use image::Frame;
use image::imageops::FilterType;

const MAX_EDGE: u32 = 512;

pub fn decode_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut image = image::load_from_memory(bytes).ok()?;
    if image.width() > MAX_EDGE || image.height() > MAX_EDGE {
        image = image.resize(MAX_EDGE, MAX_EDGE, FilterType::Triangle);
    }
    let mut bgra = image.into_rgba8();
    for pixel in bgra.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(bgra)])))
}
