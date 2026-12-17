//! Asynchronous inline rich preview inside the right-hand workbench drawer.
//!
//! Reads and classifies files off the UI thread with strict size/path bounds
//! and `(modified, len)` metadata fingerprinting so returning to an open tab
//! or receiving background updates reloads changed files without redundant IO.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use gpui::{RenderImage, Task, Window};

use crate::library::{
    ClassifiedTextPreview, TextPreviewError, classify_text_preview,
    decode_bounded_render_image, is_image_preview_ext,
    supports_lightbox_preview_ext,
};
use crate::ports::{BoundedReadError, read_bounded_file};

pub const MAX_DRAWER_TEXT_BYTES: u64 = crate::library::MAX_TEXT_PREVIEW_BYTES;
pub const MAX_DRAWER_IMAGE_BYTES: u64 = 8 * 1024 * 1024;

/// Lightweight metadata fingerprint `(modified_time, byte_len)` used to detect
/// on-disk modifications without re-reading file contents.
pub type FileFingerprint = (Option<SystemTime>, u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PreviewMode {
    #[default]
    Rendered,
    Source,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaginatedDocumentKind {
    Pdf,
    Pptx,
}

impl PaginatedDocumentKind {
    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Pptx => "PPTX",
        }
    }
}

pub enum PreviewBody {
    Loading,
    Markdown(String),
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        truncated_rows: bool,
        raw: String,
    },
    Code {
        language: String,
        formatted: Option<String>,
        raw: String,
        line_count: usize,
    },
    PlainText(String),
    Image {
        image: Arc<RenderImage>,
        dims: (u32, u32),
        ext: String,
        bytes: u64,
    },
    DocumentCard {
        kind: PaginatedDocumentKind,
        bytes: u64,
    },
    OfficeDocument {
        markdown: String,
        truncated: bool,
        bytes: u64,
    },
    Workbook {
        sheets: Vec<flowy_agent::OfficeSheetTable>,
        truncated_sheets: bool,
        bytes: u64,
    },
    PresentationOutline {
        slide_count: usize,
        outline_markdown: String,
        truncated: bool,
        bytes: u64,
    },
    Notice(&'static str),
}

impl std::fmt::Debug for PreviewBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Loading => f.write_str("PreviewBody::Loading"),
            Self::Markdown(s) => f
                .debug_tuple("PreviewBody::Markdown")
                .field(&s.len())
                .finish(),
            Self::Table { headers, rows, .. } => f
                .debug_struct("PreviewBody::Table")
                .field("cols", &headers.len())
                .field("rows", &rows.len())
                .finish(),
            Self::Code {
                language,
                line_count,
                ..
            } => f
                .debug_struct("PreviewBody::Code")
                .field("language", language)
                .field("line_count", line_count)
                .finish(),
            Self::PlainText(s) => f
                .debug_tuple("PreviewBody::PlainText")
                .field(&s.len())
                .finish(),
            Self::Image {
                dims, ext, bytes, ..
            } => f
                .debug_struct("PreviewBody::Image")
                .field("dims", dims)
                .field("ext", ext)
                .field("bytes", bytes)
                .finish(),
            Self::DocumentCard { kind, bytes } => f
                .debug_struct("PreviewBody::DocumentCard")
                .field("kind", kind)
                .field("bytes", bytes)
                .finish(),
            Self::OfficeDocument {
                markdown,
                truncated,
                bytes,
            } => f
                .debug_struct("PreviewBody::OfficeDocument")
                .field("len", &markdown.len())
                .field("truncated", truncated)
                .field("bytes", bytes)
                .finish(),
            Self::Workbook {
                sheets,
                truncated_sheets,
                bytes,
            } => f
                .debug_struct("PreviewBody::Workbook")
                .field("sheets", &sheets.len())
                .field("truncated_sheets", truncated_sheets)
                .field("bytes", bytes)
                .finish(),
            Self::PresentationOutline {
                slide_count,
                outline_markdown,
                truncated,
                bytes,
            } => f
                .debug_struct("PreviewBody::PresentationOutline")
                .field("slide_count", slide_count)
                .field("len", &outline_markdown.len())
                .field("truncated", truncated)
                .field("bytes", bytes)
                .finish(),
            Self::Notice(key) => {
                f.debug_tuple("PreviewBody::Notice").field(key).finish()
            }
        }
    }
}

#[derive(Default)]
pub struct PreviewState {
    pub file: Option<String>,
    pub artifact_id: Option<String>,
    pub source_root_session_id: Option<String>,
    pub source_work_id: Option<String>,
    pub source_work_title: Option<String>,
    pub mode: PreviewMode,
    pub active_sheet: usize,
    body: Option<PreviewBody>,
    pub fingerprint: Option<FileFingerprint>,
    pub generation: u64,
    pub task: Option<Task<()>>,
    pub refresh_task: Option<Task<()>>,
    pub copied_generation: Option<u64>,
    pub copy_task: Option<Task<()>>,
    pending_image_drops: Vec<Arc<RenderImage>>,
}

impl PreviewState {
    #[must_use]
    pub const fn body(&self) -> Option<&PreviewBody> {
        self.body.as_ref()
    }

    /// Replaces `body`, queuing any evicted GPU [`RenderImage`] so the next
    /// frame releases its atlas slot via `cx.drop_image`.
    pub fn set_body(&mut self, next: Option<PreviewBody>) {
        if let Some(PreviewBody::Image { image, .. }) =
            std::mem::replace(&mut self.body, next)
        {
            self.pending_image_drops.push(image);
        }
    }

    pub fn drain_evicted_images(
        &mut self,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        for image in self.pending_image_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn pending_image_drop_count(&self) -> usize {
        self.pending_image_drops.len()
    }

    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.file = None;
        self.artifact_id = None;
        self.source_root_session_id = None;
        self.source_work_id = None;
        self.source_work_title = None;
        self.mode = PreviewMode::Rendered;
        self.active_sheet = 0;
        self.set_body(None);
        self.fingerprint = None;
        self.task = None;
        self.refresh_task = None;
        self.copied_generation = None;
        self.copy_task = None;
    }
}

#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024. * 1024.))
    }
}

#[must_use]
pub const fn supports_mode_toggle(body: &PreviewBody) -> bool {
    matches!(
        body,
        PreviewBody::Markdown(_)
            | PreviewBody::Table { .. }
            | PreviewBody::Code { .. }
            | PreviewBody::OfficeDocument { .. }
            | PreviewBody::Workbook { .. }
            | PreviewBody::PresentationOutline { .. }
    )
}

#[must_use]
pub fn extension_supports_fullscreen(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(supports_lightbox_preview_ext)
}

/// Safely probes `(modified, len)` for a local regular file in one
/// `symlink_metadata` pass (returns `None` when missing, moved, or unsafe link).
#[must_use]
pub fn probe_file_fingerprint(path: &str) -> Option<FileFingerprint> {
    let safe = crate::ports::resolve_safe_local_file(path)?;
    let meta = flowy_core::fs::symlink_metadata(&safe).ok()?;
    if !meta.is_file() || crate::ports::is_link_or_unsafe_reparse(&safe, &meta)
    {
        return None;
    }
    Some((meta.modified().ok(), meta.len()))
}

const fn map_bounded_read_error(error: BoundedReadError) -> &'static str {
    match error {
        BoundedReadError::TooLarge => "chat.preview_too_large",
        BoundedReadError::NotFound | BoundedReadError::Io => {
            "chat.preview_missing"
        }
    }
}

/// Loads and classifies a safe local file alongside its `(modified, len)`
/// metadata fingerprint in a single open pass.
#[must_use]
pub fn load_file_preview_with_fingerprint(
    path: &str,
) -> (PreviewBody, Option<FileFingerprint>) {
    let Ok((safe_path, file, meta)) =
        crate::ports::open_safe_local_regular_file(Path::new(path))
    else {
        return (PreviewBody::Notice("chat.preview_missing"), None);
    };

    let fingerprint = Some((meta.modified().ok(), meta.len()));
    let extension = safe_path
        .extension()
        .and_then(|ext| ext.to_str())
        .map_or_else(String::new, str::to_ascii_lowercase);

    let body = match extension.as_str() {
        ext if is_image_preview_ext(ext) => {
            let bytes = match read_bounded_file(
                file,
                meta.len(),
                MAX_DRAWER_IMAGE_BYTES,
            ) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return (
                        PreviewBody::Notice(map_bounded_read_error(error)),
                        fingerprint,
                    );
                }
            };
            let byte_len = bytes.len() as u64;
            match decode_bounded_render_image(&bytes) {
                Ok((image, dims)) => PreviewBody::Image {
                    image,
                    dims,
                    ext: extension,
                    bytes: byte_len,
                },
                Err("library.error.large") => {
                    PreviewBody::Notice("chat.preview_too_large")
                }
                Err(_) => PreviewBody::Notice("library.error.render"),
            }
        }
        "pdf" => PreviewBody::DocumentCard {
            kind: PaginatedDocumentKind::Pdf,
            bytes: meta.len(),
        },
        "docx" | "xlsx" | "pptx" => {
            let bytes = match read_bounded_file(
                file,
                meta.len(),
                flowy_agent::MAX_OFFICE_PREVIEW_BYTES,
            ) {
                Ok(bytes) => bytes,
                Err(error) => {
                    if extension == "pptx" {
                        return (
                            PreviewBody::DocumentCard {
                                kind: PaginatedDocumentKind::Pptx,
                                bytes: meta.len(),
                            },
                            fingerprint,
                        );
                    }
                    return (
                        PreviewBody::Notice(map_bounded_read_error(error)),
                        fingerprint,
                    );
                }
            };
            match flowy_agent::parse_office_preview_bytes(&extension, &bytes) {
                Ok(flowy_agent::OfficePreviewDocument::Docx {
                    markdown,
                    truncated,
                }) => PreviewBody::OfficeDocument {
                    markdown,
                    truncated,
                    bytes: meta.len(),
                },
                Ok(flowy_agent::OfficePreviewDocument::Xlsx {
                    sheets,
                    truncated_sheets,
                }) => PreviewBody::Workbook {
                    sheets,
                    truncated_sheets,
                    bytes: meta.len(),
                },
                Ok(flowy_agent::OfficePreviewDocument::Pptx {
                    slide_count,
                    outline_markdown,
                    truncated,
                }) => PreviewBody::PresentationOutline {
                    slide_count,
                    outline_markdown,
                    truncated,
                    bytes: meta.len(),
                },
                Err(error) => {
                    if extension == "pptx" {
                        PreviewBody::DocumentCard {
                            kind: PaginatedDocumentKind::Pptx,
                            bytes: meta.len(),
                        }
                    } else {
                        let notice = match error {
                            flowy_agent::OfficePreviewError::TooLarge => {
                                "chat.preview_too_large"
                            }
                            flowy_agent::OfficePreviewError::InvalidArchive
                            | flowy_agent::OfficePreviewError::ParseFailed
                            | flowy_agent::OfficePreviewError::Unsupported => {
                                "drawer.preview_office_invalid"
                            }
                        };
                        PreviewBody::Notice(notice)
                    }
                }
            }
        }
        _ => {
            let bytes = match read_bounded_file(
                file,
                meta.len(),
                MAX_DRAWER_TEXT_BYTES,
            ) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return (
                        PreviewBody::Notice(map_bounded_read_error(error)),
                        fingerprint,
                    );
                }
            };
            match classify_text_preview(&extension, &bytes) {
                Ok(ClassifiedTextPreview::Markdown(text)) => {
                    PreviewBody::Markdown(text)
                }
                Ok(ClassifiedTextPreview::Table {
                    headers,
                    rows,
                    truncated_rows,
                    raw,
                }) => PreviewBody::Table {
                    headers,
                    rows,
                    truncated_rows,
                    raw,
                },
                Ok(ClassifiedTextPreview::Code {
                    language,
                    formatted,
                    raw,
                    line_count,
                }) => PreviewBody::Code {
                    language,
                    formatted,
                    raw,
                    line_count,
                },
                Ok(ClassifiedTextPreview::PlainText(text)) => {
                    PreviewBody::PlainText(text)
                }
                Err(TextPreviewError::TooLarge) => {
                    PreviewBody::Notice("chat.preview_too_large")
                }
                Err(TextPreviewError::Binary) => {
                    PreviewBody::Notice("chat.preview_binary")
                }
            }
        }
    };
    (body, fingerprint)
}

#[cfg(test)]
#[must_use]
pub fn load_file_preview(path: &str) -> PreviewBody {
    load_file_preview_with_fingerprint(path).0
}

pub(in crate::drawer) fn copyable_text(
    body: &PreviewBody,
    mode: PreviewMode,
    active_sheet: usize,
) -> Option<&str> {
    match body {
        PreviewBody::Markdown(text)
        | PreviewBody::PlainText(text)
        | PreviewBody::OfficeDocument { markdown: text, .. }
        | PreviewBody::PresentationOutline {
            outline_markdown: text,
            ..
        } => Some(text.as_str()),
        PreviewBody::Table { raw, .. } => Some(raw.as_str()),
        PreviewBody::Workbook { sheets, .. } => sheets
            .get(active_sheet.min(sheets.len().saturating_sub(1)))
            .map(|sheet| sheet.raw_tsv.as_str())
            .filter(|text| !text.is_empty()),
        PreviewBody::Code { formatted, raw, .. } => {
            Some(if mode == PreviewMode::Source {
                raw.as_str()
            } else {
                formatted.as_deref().unwrap_or(raw.as_str())
            })
        }
        _ => None,
    }
}
