//! `JianyingPro` draft zip: one video track, timed dialogue, and a sidecar SRT.

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_media_compose::time_dialogue;
use flowy_production::{ProductionStore, cue_lines};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::export::aspect_pixels;

struct Clip {
    number: i64,
    title: String,
    rel: String,
    duration_ms: u64,
    description: String,
}

pub fn export_jianying(
    store: &ProductionStore,
    episode_id: &str,
    selected: &[String],
) -> Result<String, String> {
    let episode = store
        .episodes()
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|row| row.id == episode_id)
        .ok_or_else(|| "episode".to_string())?;
    let aspect = store
        .project()
        .map_err(|_| "store".to_string())?
        .map_or_else(|| "9:16".to_string(), |project| project.aspect_ratio);
    let (width, height) = aspect_pixels(&aspect);
    let mut clips = Vec::new();
    for segment in store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?
    {
        if !selected.is_empty()
            && !selected.iter().any(|id| id == &segment.id)
        {
            continue;
        }
        let Some(take) = store
            .primary_take(&segment.id)
            .map_err(|_| "store".to_string())?
        else {
            continue;
        };
        let seconds = u64::from(u32::try_from(segment.duration_secs).unwrap_or(8));
        clips.push(Clip {
            number: segment.segment_number,
            title: segment.title,
            rel: take.rel_path,
            duration_ms: seconds.saturating_mul(1000).max(100),
            description: segment.description,
        });
    }
    if clips.is_empty() {
        return Err("export".to_string());
    }
    let folder = format!(
        "EP{:02}_jianying",
        u32::try_from(episode.episode_number).unwrap_or(1)
    );
    let draft_id = draft_token(&folder);
    let mut entries = Vec::new();
    let mut videos = Vec::new();
    let mut segments = Vec::new();
    let mut timeline = 0_u64;
    let mut spoken = Vec::new();
    for clip in &clips {
        let bytes = store
            .read_rel(&clip.rel)
            .map_err(|_| "export".to_string())?;
        let ext = std::path::Path::new(&clip.rel)
            .extension()
            .and_then(|text| text.to_str())
            .unwrap_or("mp4");
        let res = format!(
            "Resources/shot_{:03}.{ext}",
            u32::try_from(clip.number).unwrap_or(0)
        );
        entries.push((format!("{folder}/{res}"), bytes));
        let material = draft_token(&format!("{draft_id}-{}", clip.number));
        let duration_us = clip.duration_ms.saturating_mul(1000);
        videos.push(json!({
            "id": material,
            "type": "video",
            "path": format!("##_draftpath_placeholder_0E685133-18CE-45ED-8CB8-2904A212EC80_##/{res}"),
            "material_name": format!("S{}_{}", clip.number, clip.title),
            "width": width,
            "height": height,
            "duration": duration_us,
            "has_audio": true
        }));
        segments.push(json!({
            "id": draft_token(&format!("{material}-seg")),
            "material_id": material,
            "visible": true,
            "volume": 1.0,
            "source_timerange": { "start": 0, "duration": duration_us },
            "target_timerange": { "start": timeline.saturating_mul(1000), "duration": duration_us }
        }));
        spoken.extend(cue_lines(&clip.description));
        timeline = timeline.saturating_add(clip.duration_ms);
    }
    let spans = time_dialogue(
        &spoken.iter().map(String::as_str).collect::<Vec<_>>(),
        timeline.max(1),
    )
    .unwrap_or_default();
    let mut texts = Vec::new();
    let mut text_segments = Vec::new();
    for (index, span) in spans.iter().enumerate() {
        let material = draft_token(&format!("{draft_id}-cue-{index}"));
        let start_us = span.start_ms.saturating_mul(1000);
        let duration_us = span
            .end_ms
            .saturating_sub(span.start_ms)
            .saturating_mul(1000)
            .max(200_000);
        texts.push(json!({
            "id": material,
            "type": "subtitle",
            "content": json!({
                "text": span.text,
                "styles": [{
                    "fill": { "content": { "solid": { "color": [1, 1, 1] } } },
                    "size": 8,
                    "strokes": [{ "content": { "solid": { "color": [0, 0, 0] } }, "width": 0.08 }],
                    "range": [0, span.text.chars().count()]
                }]
            }).to_string()
        }));
        text_segments.push(json!({
            "id": draft_token(&format!("{material}-seg")),
            "material_id": material,
            "visible": true,
            "target_timerange": { "start": start_us, "duration": duration_us },
            "clip": { "transform": { "x": 0, "y": -0.78 } }
        }));
    }
    let mut tracks = vec![json!({
        "id": draft_token(&format!("{draft_id}-video")),
        "type": "video",
        "attribute": 0,
        "flag": 0,
        "segments": segments
    })];
    if !text_segments.is_empty() {
        tracks.push(json!({
            "id": draft_token(&format!("{draft_id}-text")),
            "type": "text",
            "attribute": 0,
            "flag": 0,
            "segments": text_segments
        }));
    }
    let duration_us = timeline.saturating_mul(1000);
    let content = json!({
        "id": draft_id,
        "version": 360_000,
        "fps": 30.0,
        "duration": duration_us,
        "canvas_config": {
            "width": width,
            "height": height,
            "ratio": if aspect.trim() == "9:16" { "9:16" } else { "16:9" }
        },
        "materials": {
            "videos": videos,
            "texts": texts,
            "audios": [],
            "stickers": []
        },
        "tracks": tracks
    });
    let now_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_micros());
    let meta = json!({
        "draft_id": draft_id,
        "draft_name": folder,
        "draft_fold_path": "",
        "tm_draft_create": now_us,
        "tm_draft_modified": now_us,
        "tm_duration": duration_us,
        "draft_materials": [{ "type": 0, "value": [] }]
    });
    entries.push((
        format!("{folder}/draft_content.json"),
        pretty(&content).into_bytes(),
    ));
    entries.push((
        format!("{folder}/draft_meta_info.json"),
        pretty(&meta).into_bytes(),
    ));
    if !spans.is_empty() {
        entries.push((
            format!("{folder}/subtitles.srt"),
            srt_text(&spans).into_bytes(),
        ));
    }
    let readme = format!(
        "【{folder} — 剪映专业版草稿导入说明】\n\n1. 解压本压缩包，得到草稿文件夹：{folder}\n2. 将整个文件夹复制到剪映专业版的本地草稿目录：\n   - macOS: ~/Movies/JianyingPro/User Data/Projects/com.lveditor.draft/\n   - Windows: %LOCALAPPDATA%\\JianyingPro\\User Data\\Projects\\com.lveditor.draft\\\n3. 重启或刷新剪映专业版首页，即可看到该草稿。\n4. 如需单独导入字幕，压缩包内同时附带了标准 subtitles.srt 文件。\n"
    );
    entries.push((
        format!("{folder}/README-导入剪映说明.txt"),
        readme.into_bytes(),
    ));
    let zip = zip_store(&entries);
    let rel = format!("成片/{folder}.zip");
    store
        .write_rel(&rel, &zip)
        .map_err(|_| "store".to_string())?;
    Ok(rel)
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}

fn draft_token(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let hex = digest
        .iter()
        .take(16)
        .fold(String::new(), |mut out, byte| {
            let _ = write!(out, "{byte:02X}");
            out
        });
    format!(
        "{}-{}-{}-{}-{}",
        hex.get(0..8).unwrap_or("00000000"),
        hex.get(8..12).unwrap_or("0000"),
        hex.get(12..16).unwrap_or("0000"),
        hex.get(16..20).unwrap_or("0000"),
        hex.get(20..32).unwrap_or("000000000000")
    )
}

fn srt_text(spans: &[flowy_media_compose::CueSpan]) -> String {
    let mut text = String::new();
    for (index, span) in spans.iter().enumerate() {
        let _ = write!(
            text,
            "{}\n{} --> {}\n{}\n\n",
            index + 1,
            stamp(span.start_ms, ','),
            stamp(span.end_ms, ','),
            span.text
        );
    }
    text
}

fn stamp(ms: u64, millis_sep: char) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let seconds = (ms / 1000) % 60;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02}{millis_sep}{millis:03}")
}

fn zip_store(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut local = Vec::new();
    let mut central = Vec::new();
    let mut offset = 0_u32;
    for (name, data) in entries {
        let name_bytes = name.replace('\\', "/").into_bytes();
        let crc = crc32(data);
        let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(u16::MAX);
        let mut header = Vec::with_capacity(30);
        header.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        header.extend_from_slice(&20_u16.to_le_bytes());
        header.extend_from_slice(&0x0800_u16.to_le_bytes());
        header.extend_from_slice(&0_u16.to_le_bytes());
        header.extend_from_slice(&0_u16.to_le_bytes());
        header.extend_from_slice(&0x5421_u16.to_le_bytes());
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes());
        header.extend_from_slice(&name_len.to_le_bytes());
        header.extend_from_slice(&0_u16.to_le_bytes());
        local.extend_from_slice(&header);
        local.extend_from_slice(&name_bytes);
        local.extend_from_slice(data);
        let mut dir = Vec::with_capacity(46);
        dir.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        dir.extend_from_slice(&20_u16.to_le_bytes());
        dir.extend_from_slice(&20_u16.to_le_bytes());
        dir.extend_from_slice(&0x0800_u16.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0x5421_u16.to_le_bytes());
        dir.extend_from_slice(&crc.to_le_bytes());
        dir.extend_from_slice(&size.to_le_bytes());
        dir.extend_from_slice(&size.to_le_bytes());
        dir.extend_from_slice(&name_len.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0_u16.to_le_bytes());
        dir.extend_from_slice(&0_u32.to_le_bytes());
        dir.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&dir);
        central.extend_from_slice(&name_bytes);
        offset = offset
            .saturating_add(30)
            .saturating_add(u32::from(name_len))
            .saturating_add(size);
    }
    let count = u16::try_from(entries.len()).unwrap_or(u16::MAX);
    let central_size = u32::try_from(central.len()).unwrap_or(u32::MAX);
    local.extend_from_slice(&central);
    local.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    local.extend_from_slice(&0_u16.to_le_bytes());
    local.extend_from_slice(&0_u16.to_le_bytes());
    local.extend_from_slice(&count.to_le_bytes());
    local.extend_from_slice(&count.to_le_bytes());
    local.extend_from_slice(&central_size.to_le_bytes());
    local.extend_from_slice(&offset.to_le_bytes());
    local.extend_from_slice(&0_u16.to_le_bytes());
    local
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
