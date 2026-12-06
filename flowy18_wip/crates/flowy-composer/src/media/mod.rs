//! Shared asynchronous image thumbnail cache and reusable thumbnail tiles/grids
//! used across `flowy-composer` and `flowy-studio` feeds.

mod thumbnail_cache;
mod thumbnail_view;

pub use thumbnail_cache::{
    ImageThumbnailCache, ThumbnailState, is_image_attachment,
    supports_raster_thumbnail,
};
pub use thumbnail_view::{
    ThumbnailFallbackTone, ThumbnailGridItem, ThumbnailTileSpec,
    render_thumbnail_grid, render_thumbnail_tile,
};

/// Formats an attachment byte length into a concise human-readable label.
#[must_use]
pub fn format_attachment_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}
