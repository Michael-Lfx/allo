//! ffmpeg lookup reused from the 1.8 search order. No silent download.

use std::path::{Path, PathBuf};

use flowy_media_compose::resolve_ffmpeg;

pub(super) fn ffmpeg_binary(data_root: &Path) -> Option<PathBuf> {
    if let Some(configured) = std::env::var_os("FLOWY_FFMPEG")
        && let Some(path) = found_ffmpeg(PathBuf::from(configured))
    {
        return Some(path);
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(path) = found_ffmpeg(data_root.join("bin").join(name)) {
        return Some(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        if let Some(path) = found_ffmpeg(dir.join("bin").join(name)) {
            return Some(path);
        }
        if let Some(path) = found_ffmpeg(dir.join(name)) {
            return Some(path);
        }
    }
    ffmpeg_on_path(name)
}

fn found_ffmpeg(path: PathBuf) -> Option<PathBuf> {
    resolve_ffmpeg(&path).ok().map(|()| path)
}

fn ffmpeg_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        if let Some(path) = found_ffmpeg(dir.join(name)) {
            return Some(path);
        }
    }
    None
}
