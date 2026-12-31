//! Live film restore and archive. 1.7.7 keeps the playable cut at
//! `{artifact_root}/final_video.mp4` and versions under `films/vN`.
//! Import and publish rehydrate the live cut when only an archive remains.

use std::path::{Path, PathBuf};

use crate::error::VimaxResult;
use crate::shot::{COVER_FILENAME, FINAL_VIDEO_FILENAME};

pub const FILM_COVER_PNG: &str = "cover.png";
const FILMS_DIR: &str = "films";
const TAKE_PREFIX: &str = "v";
const CURRENT_TAKE_FILENAME: &str = "current.json";
const ARTIFACT_ROOTS: &[&str] = &["idea2video", "script2video", "novel2video"];

#[must_use]
pub fn usable_video(path: &Path) -> bool {
    flowy_core::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

#[must_use]
pub fn find_cover(dir: &Path) -> Option<PathBuf> {
    for name in [FILM_COVER_PNG, COVER_FILENAME, "cover.jpeg", "cover.webp"] {
        let path = dir.join(name);
        if flowy_core::fs::is_file(&path) {
            return Some(path);
        }
    }
    None
}

#[must_use]
pub fn live_cover_path(working: &Path) -> PathBuf {
    find_cover(working).unwrap_or_else(|| working.join(COVER_FILENAME))
}

/// Copy a missing live cut back from `films/vN` or a 1.7.7 artifact root.
pub fn restore_session_live_film(working: &Path) -> Option<PathBuf> {
    let live = working.join(FINAL_VIDEO_FILENAME);
    if usable_video(&live) {
        ensure_cover_aliases(working, working);
        return Some(live);
    }
    for root in film_roots(working) {
        if let Some(source) = live_or_archived_film(&root) {
            if source != live {
                let _ = flowy_core::fs::copy(&source, &live);
            }
            let cover_root = source.parent().unwrap_or(root.as_path());
            ensure_cover_aliases(working, cover_root);
            if usable_video(&live) {
                return Some(live);
            }
        }
    }
    None
}

pub fn archive_live_film(working: &Path) -> VimaxResult<u32> {
    let live = working.join(FINAL_VIDEO_FILENAME);
    if !usable_video(&live) {
        return Ok(0);
    }
    let films = working.join(FILMS_DIR);
    flowy_core::fs::create_dir_all(&films)?;
    let next = next_take_version(&films);
    let dest = films.join(format!("{TAKE_PREFIX}{next}"));
    flowy_core::fs::create_dir_all(&dest)?;
    flowy_core::fs::copy(&live, dest.join(FINAL_VIDEO_FILENAME))?;
    if let Some(cover) = find_cover(working) {
        let name = cover
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(FILM_COVER_PNG);
        let _ = flowy_core::fs::copy(&cover, dest.join(name));
        if name != FILM_COVER_PNG {
            let _ = flowy_core::fs::copy(&cover, dest.join(FILM_COVER_PNG));
        }
    }
    let pointer = serde_json::json!({ "take": next });
    flowy_core::fs::write(
        films.join(CURRENT_TAKE_FILENAME),
        serde_json::to_vec(&pointer).unwrap_or_else(|_| b"{}".to_vec()),
    )?;
    Ok(next)
}

/// List archived film versions, newest last.
#[must_use]
pub fn list_films(working: &Path) -> Vec<(u32, PathBuf)> {
    let films = working.join(FILMS_DIR);
    let mut rows = Vec::new();
    let Ok(entries) = flowy_core::fs::read_dir(&films) else {
        return rows;
    };
    for entry in entries.flatten() {
        let Some(version) = take_version(&entry.file_name()) else {
            continue;
        };
        let video = entry.path().join(FINAL_VIDEO_FILENAME);
        if usable_video(&video) {
            rows.push((version, video));
        }
    }
    rows.sort_by_key(|row| row.0);
    rows
}

/// Restore an archived take as the live cut.
pub fn select_film(working: &Path, version: u32) -> VimaxResult<PathBuf> {
    let source = working
        .join(FILMS_DIR)
        .join(format!("{TAKE_PREFIX}{version}"))
        .join(FINAL_VIDEO_FILENAME);
    if !usable_video(&source) {
        return Err(crate::error::VimaxError::InvalidParams(
            "film version not found".into(),
        ));
    }
    let live = working.join(FINAL_VIDEO_FILENAME);
    flowy_core::fs::copy(&source, &live)?;
    let take_dir = working
        .join(FILMS_DIR)
        .join(format!("{TAKE_PREFIX}{version}"));
    if let Some(cover) = find_cover(&take_dir) {
        for name in [COVER_FILENAME, FILM_COVER_PNG] {
            let _ = flowy_core::fs::copy(&cover, working.join(name));
        }
    }
    let pointer = serde_json::json!({ "take": version });
    let _ = flowy_core::fs::write(
        working.join(FILMS_DIR).join(CURRENT_TAKE_FILENAME),
        serde_json::to_vec(&pointer).unwrap_or_else(|_| b"{}".to_vec()),
    );
    Ok(live)
}

fn film_roots(working: &Path) -> Vec<PathBuf> {
    let mut roots = vec![working.to_path_buf()];
    for name in ARTIFACT_ROOTS {
        let path = working.join(name);
        if flowy_core::fs::is_dir(&path) {
            roots.push(path);
        }
    }
    roots
}

fn live_or_archived_film(root: &Path) -> Option<PathBuf> {
    let live = root.join(FINAL_VIDEO_FILENAME);
    if usable_video(&live) {
        return Some(live);
    }
    archived_film_dir(root).map(|dir| dir.join(FINAL_VIDEO_FILENAME))
}

fn archived_film_dir(root: &Path) -> Option<PathBuf> {
    let films = root.join(FILMS_DIR);
    if let Some(version) = current_take_version(&films) {
        let dir = films.join(format!("{TAKE_PREFIX}{version}"));
        if usable_video(&dir.join(FINAL_VIDEO_FILENAME)) {
            return Some(dir);
        }
    }
    let mut best: Option<(u32, PathBuf)> = None;
    let Ok(entries) = flowy_core::fs::read_dir(&films) else {
        return None;
    };
    for entry in entries.flatten() {
        let Some(version) = take_version(&entry.file_name()) else {
            continue;
        };
        let dir = entry.path();
        if !usable_video(&dir.join(FINAL_VIDEO_FILENAME)) {
            continue;
        }
        if best.as_ref().is_none_or(|(current, _)| version > *current) {
            best = Some((version, dir));
        }
    }
    best.map(|(_, dir)| dir)
}

fn current_take_version(films: &Path) -> Option<u32> {
    let text =
        flowy_core::fs::read_to_string(films.join(CURRENT_TAKE_FILENAME))
            .ok()?;
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()?
        .get("take")?
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

fn next_take_version(films: &Path) -> u32 {
    let mut next = 1_u32;
    let Ok(entries) = flowy_core::fs::read_dir(films) else {
        return next;
    };
    for entry in entries.flatten() {
        if let Some(version) = take_version(&entry.file_name()) {
            next = next.max(version.saturating_add(1));
        }
    }
    next
}

fn take_version(name: &std::ffi::OsStr) -> Option<u32> {
    name.to_str()?.strip_prefix(TAKE_PREFIX)?.parse().ok()
}

fn ensure_cover_aliases(working: &Path, source_root: &Path) {
    let Some(source) = find_cover(source_root).or_else(|| find_cover(working))
    else {
        return;
    };
    for name in [COVER_FILENAME, FILM_COVER_PNG] {
        let dest = working.join(name);
        if dest != source && !flowy_core::fs::is_file(&dest) {
            let _ = flowy_core::fs::copy(&source, &dest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_copies_archived_take_to_live_cut() {
        let dir = tempfile::tempdir().expect("temp");
        let working = dir.path();
        let archived = working.join("films").join("v1");
        flowy_core::fs::create_dir_all(&archived).expect("films");
        flowy_core::fs::write(
            archived.join(FINAL_VIDEO_FILENAME),
            b"archived-film",
        )
        .expect("film");
        flowy_core::fs::write(archived.join(FILM_COVER_PNG), b"png")
            .expect("cover");
        let live =
            restore_session_live_film(working).expect("restore live film");
        assert_eq!(live, working.join(FINAL_VIDEO_FILENAME));
        assert!(usable_video(&live));
        assert!(flowy_core::fs::is_file(working.join(FILM_COVER_PNG)));
        assert!(flowy_core::fs::is_file(working.join(COVER_FILENAME)));
    }

    #[test]
    fn restore_reads_177_artifact_root() {
        let dir = tempfile::tempdir().expect("temp");
        let working = dir.path();
        let artifact = working.join("idea2video");
        flowy_core::fs::create_dir_all(&artifact).expect("artifact");
        flowy_core::fs::write(
            artifact.join(FINAL_VIDEO_FILENAME),
            b"idea-film",
        )
        .expect("film");
        flowy_core::fs::write(artifact.join(FILM_COVER_PNG), b"png")
            .expect("cover");
        restore_session_live_film(working).expect("restore artifact film");
        assert!(usable_video(&working.join(FINAL_VIDEO_FILENAME)));
    }
}
