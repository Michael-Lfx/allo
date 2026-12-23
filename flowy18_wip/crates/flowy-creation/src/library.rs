//! Read model for the library's opus shelf.
//!
//! This is not a conversation artifact. The folder path stays here so the host
//! can open the project session. A missing folder is reported and never
//! replaced.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::catalog::{CatalogFault, OpusKind, OpusWork, load_catalog};
use crate::novel::parse_opus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpusAvailability {
    Present,
    MissingFolder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpusLibraryEntry {
    pub opus_id: String,
    pub title: String,
    pub kind: OpusKind,
    pub folder: String,
    pub session_id: Option<String>,
    pub updated_unix_ms: u64,
    pub char_count: u64,
    pub availability: OpusAvailability,
    pub logline: String,
    pub library_listed: bool,
    pub creation_listed: bool,
}

#[must_use]
pub const fn shelf_window(
    len: usize,
    offset: usize,
    window: usize,
) -> (usize, usize) {
    if window == 0 || len == 0 {
        return (0, 0);
    }
    let start = if offset > len { len } else { offset };
    let added = start.saturating_add(window);
    let end = if added > len { len } else { added };
    (start, end)
}

pub fn project_opus_library(
    catalog_path: &Path,
) -> Result<Vec<OpusLibraryEntry>, CatalogFault> {
    let catalog = load_catalog(catalog_path)?;
    let mut entries: Vec<OpusLibraryEntry> =
        catalog.works().iter().map(project_work).collect();
    entries.sort_by(|left, right| {
        right
            .updated_unix_ms
            .cmp(&left.updated_unix_ms)
            .then_with(|| left.opus_id.cmp(&right.opus_id))
    });
    Ok(entries)
}

fn project_work(work: &OpusWork) -> OpusLibraryEntry {
    let folder = PathBuf::from(work.folder());
    if flowy_core::fs::metadata(&folder).is_err() {
        return OpusLibraryEntry {
            opus_id: work.opus_id().to_string(),
            title: work.title().to_string(),
            kind: work.kind(),
            folder: work.folder().to_string(),
            session_id: work.session_id().map(str::to_string),
            updated_unix_ms: work.updated_unix_ms(),
            char_count: 0,
            availability: OpusAvailability::MissingFolder,
            logline: String::new(),
            library_listed: work.library_listed(),
            creation_listed: work.creation_listed(),
        };
    }
    let card = flowy_core::fs::read_to_string(folder.join("opus.md"))
        .map(|text| parse_opus(&text))
        .ok();
    let (title, logline) = card.map_or_else(
        || (work.title().to_string(), String::new()),
        |card| {
            let title = if card.title.is_empty() {
                work.title().to_string()
            } else {
                card.title
            };
            (title, card.logline)
        },
    );
    let (char_count, newest) = manuscript_stats(&folder);
    OpusLibraryEntry {
        opus_id: work.opus_id().to_string(),
        title,
        kind: work.kind(),
        folder: work.folder().to_string(),
        session_id: work.session_id().map(str::to_string),
        updated_unix_ms: newest.max(work.updated_unix_ms()),
        char_count,
        availability: OpusAvailability::Present,
        logline,
        library_listed: work.library_listed(),
        creation_listed: work.creation_listed(),
    }
}

fn manuscript_stats(folder: &Path) -> (u64, u64) {
    let mut chars = 0_u64;
    let mut newest = 0_u64;
    for relative in ["opus.md", "小说", "剧本"] {
        measure(folder.join(relative), &mut chars, &mut newest);
    }
    (chars, newest)
}

fn measure(path: PathBuf, chars: &mut u64, newest: &mut u64) {
    let Ok(meta) = flowy_core::fs::metadata(&path) else {
        return;
    };
    if meta.is_file() {
        measure_file(&path, chars, newest);
        return;
    }
    if !meta.is_dir() {
        return;
    }
    let Ok(entries) = flowy_core::fs::read_dir(&path) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let child = entry.path();
        let Ok(child_meta) = flowy_core::fs::metadata(&child) else {
            continue;
        };
        if child_meta.is_file() {
            measure_file(&child, chars, newest);
        }
    }
}

fn measure_file(path: &Path, chars: &mut u64, newest: &mut u64) {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    if !Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
    {
        return;
    }
    if let Some(modified) = mtime_ms(path) {
        *newest = (*newest).max(modified);
    }
    if let Ok(text) = flowy_core::fs::read_to_string(path) {
        *chars = chars.saturating_add(char_len(&text));
    }
}

fn char_len(text: &str) -> u64 {
    u64::try_from(text.chars().count()).unwrap_or(u64::MAX)
}

fn mtime_ms(path: &Path) -> Option<u64> {
    let modified = flowy_core::fs::metadata(path).ok()?.modified().ok()?;
    let millis = modified.duration_since(UNIX_EPOCH).ok()?.as_millis();
    u64::try_from(millis).ok()
}
