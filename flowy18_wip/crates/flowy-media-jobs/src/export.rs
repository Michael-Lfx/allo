//! Local concat. The argument list comes from `flowy-media-compose`.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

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
        .map_or_else(|| "16:9".to_string(), |project| project.aspect_ratio);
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
    args.push(film_rel.clone());
    let mut command = Command::new(ffmpeg);
    command.current_dir(store.opus_root());
    if args.len() > 1 {
        command.args(&args[1..]);
    }
    let status = command.status().map_err(|_| ExportFault::Spawn)?;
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
    let _ = Command::new(ffmpeg)
        .current_dir(root)
        .args([
            "-y",
            "-ss",
            "0",
            "-i",
            input_rel,
            "-frames:v",
            "1",
            poster_rel,
        ])
        .status();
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
