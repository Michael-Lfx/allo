//! One-way read of the retired JSON book.
//!
//! URLs are recorded as delivery failures so a later recover can download
//! them. This module does not write the JSON file back.

use serde_json::Value;

use crate::error::StoreError;
use crate::stage::TaskFault;
use crate::store::ProductionStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyImport {
    pub segments: u32,
    pub remote_only: u32,
}

pub fn import_legacy_json(
    store: &ProductionStore,
    body: &str,
) -> Result<LegacyImport, StoreError> {
    let value: Value = serde_json::from_str(body)?;
    let Some(clips) = value.get("clips").and_then(Value::as_array) else {
        return Ok(LegacyImport {
            segments: 0,
            remote_only: 0,
        });
    };
    let episode_id =
        store.ensure_episode(1, "导入的一集", "剧本/ep01-imported.md")?;
    let mut segments = 0_u32;
    let mut remote_only = 0_u32;
    for (index, clip) in clips.iter().enumerate() {
        let prompt = clip
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if prompt.is_empty() {
            continue;
        }
        let number = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let title = clip
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("导入段落")
            .to_string();
        let segment_id = store.insert_segment(&crate::store::SegmentDraft {
            episode_id: &episode_id,
            number,
            title: &title,
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: &prompt,
            atmosphere: "",
            video_prompt: &prompt,
            duration_secs: 10,
            scene_bible_id: None,
            join_mode: "independent",
        })?;
        segments = segments.saturating_add(1);
        if let Some(url) = clip
            .get("video_url")
            .and_then(Value::as_str)
            .filter(|url| url.starts_with("https://"))
        {
            let task_id = store.enqueue_payload(
                "video",
                Some(&episode_id),
                Some(&segment_id),
                None,
                &serde_json::json!({ "prompt": prompt, "remote": url })
                    .to_string(),
                false,
            )?;
            store.note_result_url(&task_id, url)?;
            store.fail_task(
                &task_id,
                TaskFault::DeliveryFailed,
                "legacy url was not stored",
            )?;
            remote_only = remote_only.saturating_add(1);
        }
    }
    Ok(LegacyImport {
        segments,
        remote_only,
    })
}
