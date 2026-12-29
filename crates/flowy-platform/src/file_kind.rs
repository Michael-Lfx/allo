//! Pure lexical file-extension classification and default-app openability.
//!
//! Nothing here touches the filesystem, UI tokens, or localization keys.

use std::path::Path;

/// The file-type category a filename maps onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Code,
    Document,
    Java,
    Image,
    Audio,
    Video,
    Pdf,
    Presentation,
    Spreadsheet,
    Archive,
}

/// Classifies `path` by its extension alone.
///
/// Only the last path segment counts, so `notes/report.pdf` resolves to
/// [`FileKind::Pdf`]. A name with no known extension returns `None`, which
/// lets the caller fall back to its own category.
#[must_use]
pub fn from_path(path: &str) -> Option<FileKind> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let extension = name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())?;
    match extension.as_str() {
        "java" => Some(FileKind::Java),
        "c" | "cc" | "cpp" | "cs" | "css" | "go" | "h" | "hpp" | "htm"
        | "html" | "js" | "json" | "jsx" | "kt" | "kts" | "log" | "md"
        | "markdown" | "php" | "ps1" | "py" | "rb" | "rs" | "scss" | "sh"
        | "swift" | "toml" | "ts" | "tsx" | "txt" | "xml" | "yaml" | "yml" => {
            Some(FileKind::Code)
        }
        "doc" | "docx" | "odt" | "rtf" => Some(FileKind::Document),
        "bmp" | "gif" | "jpeg" | "jpg" | "png" | "svg" | "webp" | "avif" => {
            Some(FileKind::Image)
        }
        "aac" | "flac" | "m4a" | "mp3" | "ogg" | "wav" => Some(FileKind::Audio),
        "avi" | "mkv" | "mov" | "mp4" | "webm" => Some(FileKind::Video),
        "pdf" => Some(FileKind::Pdf),
        "odp" | "ppt" | "pptx" => Some(FileKind::Presentation),
        "csv" | "ods" | "xls" | "xlsx" => Some(FileKind::Spreadsheet),
        "7z" | "bz2" | "gz" | "rar" | "tar" | "tgz" | "xz" | "zip" => {
            Some(FileKind::Archive)
        }
        _ => None,
    }
}

/// Returns whether a delivered file extension is allowlisted for opening with
/// the OS default application (blocking executables and scripts).
#[must_use]
pub fn can_open_with_default_app(file_name: &str) -> bool {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "tif"
            | "tiff"
            | "pptx"
            | "docx"
            | "xlsx"
            | "csv"
            | "tsv"
            | "txt"
            | "md"
            | "json"
            | "xml"
            | "rtf"
            | "odt"
            | "ods"
            | "odp"
            | "mp4"
            | "mov"
            | "webm"
            | "srt"
            | "ass"
    )
}

#[cfg(test)]
mod tests {
    use super::{FileKind, can_open_with_default_app, from_path};

    #[test]
    fn extensions_map_onto_the_shared_kinds() {
        let cases = [
            ("main.rs", FileKind::Code),
            ("index.html", FileKind::Code),
            ("app.js", FileKind::Code),
            ("notes.md", FileKind::Code),
            ("Main.java", FileKind::Java),
            ("report.docx", FileKind::Document),
            ("hero.png", FileKind::Image),
            ("voice.mp3", FileKind::Audio),
            ("teaser.mp4", FileKind::Video),
            ("guide.pdf", FileKind::Pdf),
            ("deck.pptx", FileKind::Presentation),
            ("budget.xlsx", FileKind::Spreadsheet),
            ("ledger.csv", FileKind::Spreadsheet),
            ("assets.zip", FileKind::Archive),
            ("assets.7z", FileKind::Archive),
            ("archive.tar.gz", FileKind::Archive),
        ];
        for (path, kind) in cases {
            assert_eq!(from_path(path), Some(kind), "{path}");
        }
    }

    #[test]
    fn extensions_are_case_insensitive() {
        assert_eq!(from_path("REPORTS.PDF"), Some(FileKind::Pdf));
        assert_eq!(from_path("Hero.JPG"), Some(FileKind::Image));
    }

    #[test]
    fn unknown_extensions_stay_unclassified() {
        for path in [
            "README",
            "1104-byd-presentation",
            "notes.unknown",
            ".gitignore",
            "",
        ] {
            assert_eq!(from_path(path), None, "{path:?}");
        }
    }

    #[test]
    fn directories_do_not_decide_the_kind() {
        assert_eq!(from_path("docs/guide.pdf"), Some(FileKind::Pdf));
        assert_eq!(
            from_path(r"C:\Users\me\paper.docx"),
            Some(FileKind::Document)
        );
    }

    #[test]
    fn default_app_allowlist_accepts_documents_and_rejects_executables() {
        assert!(can_open_with_default_app("reel.mp4"));
        assert!(can_open_with_default_app("reel.mov"));
        assert!(can_open_with_default_app("reel.webm"));
        assert!(can_open_with_default_app("episode.srt"));
        assert!(can_open_with_default_app("episode.ass"));
        assert!(can_open_with_default_app("report.PDF"));
        assert!(can_open_with_default_app("budget.xlsx"));
        assert!(!can_open_with_default_app("installer.exe"));
        assert!(!can_open_with_default_app("script.ps1"));
        assert!(!can_open_with_default_app("README"));
    }
}
