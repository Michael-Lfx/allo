//! Local ffmpeg helpers for posters and concat. Missing ffmpeg is reported.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{VimaxError, VimaxResult};
use crate::shot::{COVER_FILENAME, FINAL_VIDEO_FILENAME};

pub fn concat_videos_on_canvas(
    ffmpeg: Option<&Path>,
    clips: &[PathBuf],
    working: &Path,
    aspect: &str,
) -> VimaxResult<PathBuf> {
    let output = working.join(FINAL_VIDEO_FILENAME);
    if clips.is_empty() {
        return Err(VimaxError::InvalidParams("no clips to concat".into()));
    }
    if clips.len() == 1 {
        flowy_core::fs::copy(&clips[0], &output)?;
        return Ok(output);
    }
    let Some(binary) = ffmpeg else {
        return Err(VimaxError::msg("ffmpeg missing"));
    };
    flowy_media_compose::resolve_ffmpeg(binary)
        .map_err(|_| VimaxError::msg("ffmpeg missing"))?;
    let (width, height) = canvas_size(aspect);
    let norm_dir = working.join("concat_norm");
    let _ = flowy_core::fs::remove_dir_all(&norm_dir);
    flowy_core::fs::create_dir_all(&norm_dir)?;
    let mut normalized = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        let dest = norm_dir.join(format!("{index:03}.mp4"));
        normalize_clip(binary, clip, &dest, width, height)?;
        normalized.push(dest);
    }
    let list_path = working.join("concat.txt");
    let mut list = String::new();
    for clip in &normalized {
        let escaped = clip
            .to_string_lossy()
            .replace('\\', "/")
            .replace('\'', "'\\''");
        let _ = writeln!(list, "file '{escaped}'");
    }
    flowy_core::fs::write(&list_path, list)?;
    let copy = hidden_command(binary)
        .args(["-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path)
        .args(["-c", "copy"])
        .arg(&output)
        .status()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    if copy.success() && is_usable_video(&output) {
        let _ = flowy_core::fs::remove_dir_all(&norm_dir);
        return Ok(output);
    }
    let encode = hidden_command(binary)
        .args(["-y", "-f", "concat", "-safe", "0", "-i"])
        .arg(&list_path)
        .args(["-c:v", "libx264", "-c:a", "aac", "-pix_fmt", "yuv420p"])
        .arg(&output)
        .status()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    let _ = flowy_core::fs::remove_dir_all(&norm_dir);
    if !encode.success() {
        return Err(VimaxError::msg("ffmpeg concat failed"));
    }
    Ok(output)
}

fn canvas_size(aspect: &str) -> (u32, u32) {
    match aspect.trim() {
        "16:9" => (1280, 720),
        "1:1" => (720, 720),
        "4:3" => (960, 720),
        "3:4" => (720, 960),
        "21:9" => (1680, 720),
        _ => (720, 1280),
    }
}

fn normalize_clip(
    binary: &Path,
    input: &Path,
    dest: &Path,
    width: u32,
    height: u32,
) -> VimaxResult<()> {
    let vf = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=24"
    );
    let status = hidden_command(binary)
        .args(["-y", "-i"])
        .arg(input)
        .args([
            "-vf", &vf, "-c:v", "libx264", "-c:a", "aac", "-ar", "44100",
            "-ac", "2", "-pix_fmt", "yuv420p",
        ])
        .arg(dest)
        .status()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    if status.success() && is_usable_video(dest) {
        return Ok(());
    }
    let silent = hidden_command(binary)
        .args(["-y", "-i"])
        .arg(input)
        .args([
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=stereo:sample_rate=44100",
            "-vf",
            &vf,
            "-c:v",
            "libx264",
            "-c:a",
            "aac",
            "-shortest",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(dest)
        .status()
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    if silent.success() {
        Ok(())
    } else {
        Err(VimaxError::msg("ffmpeg normalize failed"))
    }
}

pub fn write_cover(
    ffmpeg: Option<&Path>,
    video: &Path,
    working: &Path,
) -> PathBuf {
    let cover = working.join(COVER_FILENAME);
    let Some(binary) = ffmpeg else {
        return cover;
    };
    if flowy_media_compose::resolve_ffmpeg(binary).is_err() {
        return cover;
    }
    let duration = probe_duration_secs(binary, video).unwrap_or(0.0);
    let seek = if duration > 0.4 {
        format!("{:.3}", duration * 0.15)
    } else {
        "0".into()
    };
    let _ = hidden_command(binary)
        .args(["-y", "-ss", &seek, "-i"])
        .arg(video)
        .args(["-frames:v", "1"])
        .arg(&cover)
        .status();
    let png = working.join(crate::film::FILM_COVER_PNG);
    if flowy_core::fs::is_file(&cover) && png != cover {
        let _ = flowy_core::fs::copy(&cover, &png);
    }
    cover
}

/// Crop the left third of a landscape three-view sheet for video identity refs.
#[must_use]
pub fn ensure_three_view_front_panel(
    ffmpeg: Option<&Path>,
    sheet: &Path,
) -> PathBuf {
    let Some(name) = sheet.file_name().and_then(|value| value.to_str()) else {
        return sheet.to_path_buf();
    };
    let lower = name.to_ascii_lowercase();
    if lower.contains("video_front") {
        return sheet.to_path_buf();
    }
    if !lower.contains("three_view") && !lower.contains("three-view") {
        return sheet.to_path_buf();
    }
    let stem = sheet
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("asset");
    let dest = sheet.with_file_name(format!("{stem}_video_front.png"));
    if is_usable_image(&dest) {
        return dest;
    }
    let Some(binary) = ffmpeg else {
        return sheet.to_path_buf();
    };
    if flowy_media_compose::resolve_ffmpeg(binary).is_err() {
        return sheet.to_path_buf();
    }
    let Some((width, height)) = probe_size(binary, sheet) else {
        return sheet.to_path_buf();
    };
    if width < 48 || height < 16 || width < height.saturating_mul(3) / 2 {
        return sheet.to_path_buf();
    }
    let panel = (width / 3).max(16);
    let inset = (panel / 25).max(2);
    let crop_w = panel.saturating_sub(inset).max(16);
    let vf = format!("crop={crop_w}:{height}:0:0");
    let ok = hidden_command(binary)
        .args(["-y", "-i"])
        .arg(sheet)
        .args(["-vf", &vf, "-frames:v", "1"])
        .arg(&dest)
        .status()
        .is_ok_and(|status| status.success());
    if ok && is_usable_image(&dest) {
        dest
    } else {
        sheet.to_path_buf()
    }
}

fn probe_duration_secs(binary: &Path, video: &Path) -> Option<f64> {
    let output = hidden_command(binary)
        .args(["-i"])
        .arg(video)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let marker = "Duration: ";
    let start = text.find(marker)? + marker.len();
    let stamp = text.get(start..start + 11)?;
    let mut parts = stamp.split(':');
    let hours: f64 = parts.next()?.parse().ok()?;
    let minutes: f64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    Some(hours.mul_add(3600.0, minutes.mul_add(60.0, seconds)))
}

fn probe_size(binary: &Path, image: &Path) -> Option<(u32, u32)> {
    let output = hidden_command(binary)
        .args(["-i"])
        .arg(image)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    for token in text.split(|ch: char| ch == ',' || ch.is_whitespace()) {
        if let Some((w, h)) = token.split_once('x')
            && let (Ok(width), Ok(height)) =
                (w.parse::<u32>(), h.parse::<u32>())
            && width > 0
            && height > 0
        {
            return Some((width, height));
        }
    }
    None
}

pub fn extract_last_frame(
    ffmpeg: Option<&Path>,
    video: &Path,
    dest: &Path,
) -> bool {
    let Some(binary) = ffmpeg else {
        return false;
    };
    if flowy_media_compose::resolve_ffmpeg(binary).is_err() {
        return false;
    }
    hidden_command(binary)
        .args(["-y", "-sseof", "-0.1", "-i"])
        .arg(video)
        .args(["-frames:v", "1"])
        .arg(dest)
        .status()
        .is_ok_and(|status| status.success())
        && flowy_core::fs::is_file(dest)
}

const MIN_USABLE_VIDEO_BYTES: u64 = 4096;

#[must_use]
pub fn is_usable_video(path: &Path) -> bool {
    let Ok(meta) = flowy_core::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < MIN_USABLE_VIDEO_BYTES {
        return false;
    }
    let Ok(bytes) = flowy_core::fs::read(path) else {
        return false;
    };
    video_magic_kind(&bytes).is_some()
}

#[must_use]
pub fn is_usable_image(path: &Path) -> bool {
    let Ok(bytes) = flowy_core::fs::read(path) else {
        return false;
    };
    bytes.len() >= 24 && image_magic_kind(&bytes).is_some()
}

fn video_magic_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        Some("mp4")
    } else if bytes.len() >= 4 && bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        Some("webm")
    } else if bytes.len() >= 12
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"AVI "
    {
        Some("avi")
    } else {
        None
    }
}

fn image_magic_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3
        && bytes[0] == 0xFF
        && bytes[1] == 0xD8
        && bytes[2] == 0xFF
    {
        Some("jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("png")
    } else if bytes.len() >= 12
        && &bytes[0..4] == b"RIFF"
        && &bytes[8..12] == b"WEBP"
    {
        Some("webp")
    } else if bytes.starts_with(b"GIF8") {
        Some("gif")
    } else {
        None
    }
}

pub fn scrub_unusable_video(path: &Path) {
    if flowy_core::fs::is_file(path) && !is_usable_video(path) {
        let _ = flowy_core::fs::remove_file(path);
    }
}

fn hidden_command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concat_videos_rejects_empty_clip_list() {
        let dir = tempfile::tempdir().expect("temp");
        let err = concat_videos_on_canvas(None, &[], dir.path(), "16:9")
            .expect_err("empty");
        assert!(err.to_string().contains("no clips"));
    }
}
