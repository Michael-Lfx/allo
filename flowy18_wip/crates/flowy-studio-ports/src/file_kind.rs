//! Extension-to-file-kind classification and localization keys shared by
//! Studio read models and chat file cards.

pub use flowy_core::file_kind::{FileKind, from_path};

#[must_use]
pub const fn label_key(kind: FileKind) -> &'static str {
    match kind {
        FileKind::Document | FileKind::Pdf | FileKind::Presentation => {
            "deliverables.kind_document"
        }
        FileKind::Spreadsheet => "deliverables.kind_data",
        FileKind::Image => "deliverables.kind_image",
        FileKind::Code | FileKind::Java => "deliverables.kind_code",
        FileKind::Audio | FileKind::Video | FileKind::Archive => {
            "deliverables.kind_file"
        }
    }
}

#[must_use]
pub fn kind_label_key(path: &str) -> &'static str {
    from_path(path).map_or("deliverables.kind_file", label_key)
}

#[cfg(test)]
mod tests {
    use super::{FileKind, from_path, kind_label_key, label_key};

    #[test]
    fn label_keys_map_shared_file_kinds() {
        assert_eq!(from_path("guide.pdf"), Some(FileKind::Pdf));
        assert_eq!(label_key(FileKind::Pdf), "deliverables.kind_document");
        assert_eq!(kind_label_key("budget.xlsx"), "deliverables.kind_data");
        assert_eq!(kind_label_key("unknown.xyz"), "deliverables.kind_file");
    }
}
