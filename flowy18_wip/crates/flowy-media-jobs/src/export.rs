//! Local concat. The argument list comes from `flowy-media-compose`.

use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use flowy_core::fs;
use flowy_media_compose::{
    ClipInput, ComposeFault, CueSpan, Timeline, ffmpeg_args, label_args,
    resolve_ffmpeg, time_dialogue,
};
use flowy_production::{ExportRow, ProductionStore, StoreError, cue_lines};
use serde_json::Value;

#[derive(Debug)]
pub enum ExportFault {
    Store(StoreError),
    Compose(ComposeFault),
    Spawn,
}

pub fn timeline_for(
    clips: Vec<ClipInput>,
    aspect_ratio: &str,
    subtitle: Option<String>,
) -> Result<Timeline, ComposeFault> {
    let (width, height) = aspect_pixels(aspect_ratio);
    if clips.is_empty() {
        return Err(ComposeFault::Argument);
    }
    Ok(Timeline {
        clips,
        width,
        height,
        fps: 24,
        subtitle_path: subtitle,
    })
}

#[must_use]
pub fn aspect_pixels(aspect_ratio: &str) -> (u32, u32) {
    match aspect_ratio.trim() {
        "9:16" => (720, 1280),
        "1:1" => (720, 720),
        _ => (1280, 720),
    }
}

pub fn run_export(
    store: &ProductionStore,
    ffmpeg: &Path,
    job: &ExportRow,
) -> Result<String, ExportFault> {
    resolve_ffmpeg(ffmpeg).map_err(ExportFault::Compose)?;
    store
        .mark_export_running(&job.id)
        .map_err(ExportFault::Store)?;
    let aspect = store
        .project()
        .map_err(ExportFault::Store)?
        .map_or_else(|| "9:16".to_string(), |project| project.aspect_ratio);
    let ids = parse_ids(&job.segment_ids_json).map_err(ExportFault::Store)?;
    let mut clips = Vec::new();
    let mut spoken = Vec::new();
    let mut duration_ms = 0_u64;
    for id in &ids {
        let Some(take) = store.primary_take(id).map_err(ExportFault::Store)?
        else {
            store.fail_export(&job.id).map_err(ExportFault::Store)?;
            return Err(ExportFault::Compose(ComposeFault::Blocked));
        };
        let segment = store.segment(id).map_err(ExportFault::Store)?;
        let seconds =
            u64::from(u32::try_from(segment.duration_secs).unwrap_or(8));
        duration_ms = duration_ms.saturating_add(seconds.saturating_mul(1000));
        spoken.extend(cue_lines(&segment.description));
        clips.push(ClipInput {
            path: take.rel_path,
            duration_ms: seconds.saturating_mul(1000),
            has_audio: true,
        });
    }
    let subtitle = if job.burn_subtitles {
        let spans = time_dialogue(
            &spoken.iter().map(String::as_str).collect::<Vec<_>>(),
            duration_ms.max(1),
        )
        .map_err(ExportFault::Compose)?;
        let rel = format!("成片/{}-subs.srt", job.id);
        store
            .write_rel(&rel, srt_text(&spans).as_bytes())
            .map_err(ExportFault::Store)?;
        Some(rel)
    } else {
        None
    };
    let timeline =
        timeline_for(clips, &aspect, subtitle).map_err(ExportFault::Compose)?;
    let mut args = ffmpeg_args(&timeline).map_err(ExportFault::Compose)?;
    args.extend(label_args(true).iter().map(|part| (*part).to_string()));
    let film_rel = format!("成片/{}.mp4", job.id);
    if let Err(fault) = ensure_film_parent(store, &film_rel) {
        store.fail_export(&job.id).map_err(ExportFault::Store)?;
        return Err(fault);
    }
    args.push(film_rel.clone());
    let mut command = ffmpeg_command(ffmpeg);
    command.current_dir(store.opus_root());
    if args.len() > 1 {
        command.args(&args[1..]);
    }
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|_| ExportFault::Spawn)?;
    if !status.success() {
        store.fail_export(&job.id).map_err(ExportFault::Store)?;
        return Err(ExportFault::Spawn);
    }
    let episode = job.episode_id.clone();
    store
        .finish_export(&job.id, &episode, &film_rel)
        .map_err(ExportFault::Store)?;
    Ok(film_rel)
}

pub fn poster_frame(
    ffmpeg: &Path,
    input_rel: &str,
    poster_rel: &str,
    root: &Path,
) {
    if resolve_ffmpeg(ffmpeg).is_err() {
        return;
    }
    let _ = ffmpeg_command(ffmpeg)
        .current_dir(root)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-ss",
            "0",
            "-i",
            input_rel,
            "-an",
            "-frames:v",
            "1",
            "-update",
            "1",
            poster_rel,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Decode a local clip into JPEG frames for the in-app preview.
///
/// The host paints these frames. This does not open a system player.
pub fn preview_frames(
    ffmpeg: &Path,
    video: &Path,
) -> Result<Vec<Vec<u8>>, ExportFault> {
    if resolve_ffmpeg(ffmpeg).is_err() {
        return Err(ExportFault::Compose(ComposeFault::MissingBinary));
    }
    let output = ffmpeg_command(ffmpeg)
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(video)
        .args([
            "-an",
            "-vf",
            "fps=24,scale=w='min(iw,1080)':h='min(ih,1920)':force_original_aspect_ratio=decrease",
            "-q:v",
            "3",
            "-f",
            "image2pipe",
            "-vcodec",
            "mjpeg",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| ExportFault::Spawn)?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(ExportFault::Spawn);
    }
    if output.stdout.len() > 200_000_000 {
        return Err(ExportFault::Spawn);
    }
    let frames = split_mjpeg(&output.stdout);
    if frames.is_empty() {
        Err(ExportFault::Spawn)
    } else {
        Ok(frames)
    }
}

fn ffmpeg_command(ffmpeg: &Path) -> Command {
    #[cfg(windows)]
    {
        let mut command = Command::new(ffmpeg);
        hide_console(&mut command);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(ffmpeg)
    }
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

fn split_mjpeg(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut index = 0;
    while index + 1 < bytes.len() && frames.len() < 7_200 {
        if bytes[index] == 0xFF && bytes[index + 1] == 0xD8 {
            let start = index;
            index += 2;
            let mut closed = false;
            while index + 1 < bytes.len() {
                if bytes[index] == 0xFF && bytes[index + 1] == 0xD9 {
                    frames.push(bytes[start..index + 2].to_vec());
                    index += 2;
                    closed = true;
                    break;
                }
                index += 1;
            }
            if !closed {
                break;
            }
        } else {
            index += 1;
        }
    }
    frames
}

fn ensure_film_parent(
    store: &ProductionStore,
    film_rel: &str,
) -> Result<(), ExportFault> {
    let Some(path) = store.absolute_rel(film_rel) else {
        return Err(ExportFault::Store(StoreError::Path));
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| ExportFault::Store(StoreError::Io(err)))?;
    }
    Ok(())
}

fn parse_ids(json: &str) -> Result<Vec<String>, StoreError> {
    let value: Value = serde_json::from_str(json)?;
    let Some(items) = value.as_array() else {
        return Ok(Vec::new());
    };
    Ok(items
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect())
}

fn srt_text(spans: &[CueSpan]) -> String {
    let mut text = String::new();
    for (index, span) in spans.iter().enumerate() {
        let _ = write!(
            text,
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            stamp(span.start_ms),
            stamp(span.end_ms),
            span.text
        );
    }
    text
}

fn stamp(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let seconds = (ms / 1000) % 60;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use flowy_production::ProductionStore;

    use super::{ensure_film_parent, split_mjpeg};

    #[test]
    fn split_mjpeg_keeps_each_jpeg_frame() {
        let bytes = [
            0x00, 0xFF, 0xD8, 0x01, 0xFF, 0xD9, 0xFF, 0xD8, 0x02, 0xFF, 0xD9,
        ];
        let frames = split_mjpeg(&bytes);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], vec![0xFF, 0xD8, 0x01, 0xFF, 0xD9]);
        assert_eq!(frames[1], vec![0xFF, 0xD8, 0x02, 0xFF, 0xD9]);
    }

    #[test]
    fn film_parent_is_created_before_ffmpeg_writes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir()
            .join(format!("flowy-film-dir-{}-{nanos}", std::process::id()));
        let store = ProductionStore::open_memory(&root).expect("store");
        ensure_film_parent(&store, "成片/exp.mp4").expect("parent");
        assert!(flowy_core::fs::is_dir(root.join("成片")));
        let _ = std::fs::remove_dir_all(root);
    }
}
