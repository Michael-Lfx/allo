//! Conversation artifact browsing, bounded local preview, and Markdown rendering.
//! Demo fixtures belong to examples.

pub mod markdown;
pub mod model;
mod preview;
mod preview_view;
mod view;

#[cfg(test)]
pub(crate) mod test_support;

use flowy_studio_ports::file_kind::FileKind;
use flowy_ui as theme;
use gpui::{IntoElement, div, prelude::*};

pub use model::{
    ArtifactAvailability, Category, LibraryItem, LibraryModel, LibrarySort,
    LibraryView,
};
pub use preview::{
    ClassifiedTextPreview, MAX_LOCAL_PREVIEW_BYTES, MAX_TEXT_PREVIEW_BYTES,
    TablePreview, TextPreviewError, bound_display_text, classify_text_preview,
    decode_bounded_render_image, is_image_preview_ext,
    supports_lightbox_preview_ext,
};
pub use preview_view::{PreviewEvent, PreviewPanel, render_table_preview};
pub use view::{LibraryEvent, LibraryPanel, artifact_file_icon};

/// `IconPark` file-type artwork shared by library documents and chat
/// deliverables.
pub fn file_kind_icon(kind: FileKind) -> gpui::Img {
    match kind {
        FileKind::Code => theme::icons::code_file(),
        FileKind::Document => theme::icons::docx_file(),
        FileKind::Java => theme::icons::java_file(),
        FileKind::Image => theme::icons::jpg_file(),
        FileKind::Audio => theme::icons::mp3_file(),
        FileKind::Video => theme::icons::mp4_file(),
        FileKind::Pdf => theme::icons::pdf_file(),
        FileKind::Presentation => theme::icons::ppt_file(),
        FileKind::Spreadsheet => theme::icons::xls_file(),
        FileKind::Archive => theme::icons::zip_file(),
    }
}

/// Names a composed control for UI tests without changing layout, semantics or
/// paint order: the wrapper only forwards its single child.
///
/// `.debug_selector` records bounds only in debug builds with `test-support`
/// and is a no-op everywhere else.
pub fn test_control(
    selector: &'static str,
    element: impl IntoElement,
) -> impl IntoElement {
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .child(element)
}
