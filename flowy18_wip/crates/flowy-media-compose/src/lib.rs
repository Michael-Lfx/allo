//! Subtitle timing and the ffmpeg argument list.
//!
//! The host builds every argument. A model-supplied list is rejected. This
//! crate does not download ffmpeg and does not start a process.

use std::fmt::Write;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSpan {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipInput {
    pub path: String,
    pub duration_ms: u64,
    pub has_audio: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timeline {
    pub clips: Vec<ClipInput>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub subtitle_path: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportProbe {
    pub duration_ms: u64,
    pub expected_ms: u64,
    pub width: u32,
    pub height: u32,
    pub expected_width: u32,
    pub expected_height: u32,
    pub fps: u32,
    pub decodable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposeFault {
    Timing,
    Argument,
    Undecodable,
    Resolution,
    Duration,
    Blocked,
    MissingBinary,
}

pub fn time_dialogue(
    lines: &[&str],
    duration_ms: u64,
) -> Result<Vec<CueSpan>, ComposeFault> {
    let lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return Ok(Vec::new());
    }
    let count = u64::try_from(lines.len()).map_err(|_| ComposeFault::Timing)?;
    if duration_ms < count {
        return Err(ComposeFault::Timing);
    }
    let base = duration_ms / count;
    let mut spans = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let position =
            u64::try_from(index).map_err(|_| ComposeFault::Timing)?;
        let start = position.saturating_mul(base);
        let last = index.saturating_add(1) == lines.len();
        let end = if last {
            duration_ms
        } else {
            start.saturating_add(base)
        };
        if end <= start || end > duration_ms {
            return Err(ComposeFault::Timing);
        }
        spans.push(CueSpan {
            start_ms: start,
            end_ms: end,
            text: (*line).to_string(),
        });
    }
    Ok(spans)
}

pub fn ffmpeg_args(timeline: &Timeline) -> Result<Vec<String>, ComposeFault> {
    if timeline.clips.is_empty()
        || timeline.width == 0
        || timeline.height == 0
        || timeline.fps == 0
    {
        return Err(ComposeFault::Argument);
    }
    if let Some(path) = &timeline.subtitle_path
        && unsafe_token(path)
    {
        return Err(ComposeFault::Argument);
    }
    for clip in &timeline.clips {
        if unsafe_token(&clip.path) || clip.duration_ms == 0 {
            return Err(ComposeFault::Argument);
        }
    }
    let mut args = vec!["ffmpeg".to_string(), "-y".to_string()];
    for clip in &timeline.clips {
        args.push("-i".to_string());
        args.push(clip.path.clone());
    }
    let needs_silence = timeline.clips.iter().any(|clip| !clip.has_audio);
    if needs_silence {
        args.extend([
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "anullsrc=channel_layout=stereo:sample_rate=48000".to_string(),
        ]);
    }
    args.push("-filter_complex".to_string());
    args.push(filter_graph(timeline));
    args.extend([
        "-map".to_string(),
        "[v]".to_string(),
        "-map".to_string(),
        "[a]".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-pix_fmt".to_string(),
        "yuv420p".to_string(),
        "-r".to_string(),
        timeline.fps.to_string(),
        "-c:a".to_string(),
        "aac".to_string(),
    ]);
    Ok(args)
}

pub fn check_export(probe: &ExportProbe) -> Result<(), ComposeFault> {
    if !probe.decodable || probe.fps == 0 {
        return Err(ComposeFault::Undecodable);
    }
    if probe.width != probe.expected_width
        || probe.height != probe.expected_height
    {
        return Err(ComposeFault::Resolution);
    }
    let frame_ms = 1000_u64 / u64::from(probe.fps);
    if probe.duration_ms.abs_diff(probe.expected_ms) > frame_ms {
        Err(ComposeFault::Duration)
    } else {
        Ok(())
    }
}

pub const fn assemble_allowed(
    stale: bool,
    adopted: bool,
) -> Result<(), ComposeFault> {
    if stale || !adopted {
        Err(ComposeFault::Blocked)
    } else {
        Ok(())
    }
}

#[must_use]
pub const fn label_args(enabled: bool) -> &'static [&'static str] {
    if enabled {
        &["-metadata", "comment=ai-generated"]
    } else {
        &[]
    }
}

#[must_use]
pub const fn accept_model_argv(argv: &[String]) -> bool {
    argv.is_empty()
}

pub fn resolve_ffmpeg(path: &Path) -> Result<(), ComposeFault> {
    if flowy_core::fs::is_file(path) {
        Ok(())
    } else {
        Err(ComposeFault::MissingBinary)
    }
}

fn filter_graph(timeline: &Timeline) -> String {
    let silent_index = timeline.clips.len();
    let mut parts = Vec::new();
    for (index, clip) in timeline.clips.iter().enumerate() {
        parts.push(format!(
            "[{index}:v]scale={}:{},fps={},format=yuv420p[v{index}]",
            timeline.width, timeline.height, timeline.fps
        ));
        if clip.has_audio {
            parts.push(format!(
                "[{index}:a]aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo[a{index}]"
            ));
        } else {
            let seconds = millis_label(clip.duration_ms);
            parts.push(format!(
                "[{silent_index}:a]aformat=sample_fmts=fltp:sample_rates=48000:channel_layouts=stereo,atrim=0:{seconds}[a{index}]"
            ));
        }
    }
    let mut inputs = String::new();
    for index in 0..timeline.clips.len() {
        let _ = write!(inputs, "[v{index}][a{index}]");
    }
    let count = timeline.clips.len();
    if let Some(subtitles) = &timeline.subtitle_path {
        parts.push(format!(
            "{inputs}concat=n={count}:v=1:a=1[vc][a];[vc]subtitles={subtitles}[v]"
        ));
    } else {
        parts.push(format!("{inputs}concat=n={count}:v=1:a=1[v][a]"));
    }
    parts.join(";")
}

fn millis_label(duration_ms: u64) -> String {
    let whole = duration_ms / 1000;
    let fraction = duration_ms % 1000;
    format!("{whole}.{fraction:03}")
}

fn unsafe_token(value: &str) -> bool {
    value.is_empty() || value.starts_with('-') || value.contains('\n')
}
