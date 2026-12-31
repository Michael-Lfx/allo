//! Camera tree: group shots by `cam_idx`, ask the LLM for parent coverage,
//! then sanitize deadlock edges. Matches Flowy 1.7.7 `Script2Video` planning.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::backends::VimaxChat;
use crate::error::VimaxResult;
use crate::shot::ShotPacket;

const CAMERA_SYSTEM: &str = include_str!(
    "../prompts/camera_image_generator__system_prompt_template_select_reference_camera.txt"
);
const CAMERA_USER: &str = include_str!(
    "../prompts/camera_image_generator__human_prompt_template_select_reference_camera.txt"
);
const CAMERA_TREE_FORMAT: &str = "Return JSON: {\"camera_parent_items\":[null|{\"parent_cam_idx\":0,\"parent_shot_idx\":1,\"reason\":\"\",\"is_parent_fully_covers_child\":true,\"missing_info\":null}]}";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Camera {
    pub idx: i32,
    #[serde(default)]
    pub active_shot_idxs: Vec<i32>,
    #[serde(default)]
    pub parent_cam_idx: Option<i32>,
    #[serde(default)]
    pub parent_shot_idx: Option<i32>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub is_parent_fully_covers_child: Option<bool>,
    #[serde(default)]
    pub missing_info: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ParentResp {
    #[serde(default)]
    camera_parent_items: Vec<Option<ParentItem>>,
}

#[derive(Debug, Deserialize)]
struct ParentItem {
    #[serde(default)]
    parent_cam_idx: Option<i32>,
    #[serde(default)]
    parent_shot_idx: Option<i32>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    is_parent_fully_covers_child: Option<bool>,
    #[serde(default)]
    missing_info: Option<String>,
}

/// Group shots into cameras, construct parent edges, sanitize, and persist.
pub fn write_camera_tree(
    chat: &dyn VimaxChat,
    working: &Path,
    shots: &[ShotPacket],
) -> VimaxResult<Vec<Camera>> {
    let mut cameras = group_shots_into_cameras(shots);
    if cameras.len() > 1
        && let Ok(with_parents) = construct_camera_tree(chat, &cameras, shots)
    {
        cameras = with_parents;
    } else {
        assign_linear_parents(&mut cameras);
    }
    sanitize_camera_tree(&mut cameras);
    flowy_core::fs::write(
        working.join("camera_tree.json"),
        serde_json::to_vec_pretty(&cameras).unwrap_or_else(|_| b"[]".to_vec()),
    )?;
    flowy_core::fs::write(
        working.join("shot_descriptions.json"),
        serde_json::to_vec_pretty(shots).unwrap_or_else(|_| b"[]".to_vec()),
    )?;
    Ok(cameras)
}

#[must_use]
pub fn group_shots_into_cameras(shots: &[ShotPacket]) -> Vec<Camera> {
    let mut cameras_by_idx: BTreeMap<i32, Camera> = BTreeMap::new();
    for shot in shots {
        let cam =
            cameras_by_idx
                .entry(shot.cam_idx)
                .or_insert_with(|| Camera {
                    idx: shot.cam_idx,
                    ..Camera::default()
                });
        if !cam.active_shot_idxs.contains(&shot.idx) {
            cam.active_shot_idxs.push(shot.idx);
        }
    }
    if cameras_by_idx.is_empty() {
        cameras_by_idx.insert(
            0,
            Camera {
                idx: 0,
                active_shot_idxs: shots.iter().map(|shot| shot.idx).collect(),
                ..Camera::default()
            },
        );
    }
    cameras_by_idx.into_values().collect()
}

fn construct_camera_tree(
    chat: &dyn VimaxChat,
    cameras: &[Camera],
    shots: &[ShotPacket],
) -> VimaxResult<Vec<Camera>> {
    let shot_by_idx: HashMap<i32, &ShotPacket> =
        shots.iter().map(|shot| (shot.idx, shot)).collect();
    let mut camera_seq = String::from("<CAMERA_SEQ>\n");
    for cam in cameras {
        let _ = writeln!(camera_seq, "<CAMERA_{}>", cam.idx);
        for shot_idx in &cam.active_shot_idxs {
            let desc = shot_by_idx.get(shot_idx).map_or("", |shot| {
                if shot.visual_desc.trim().is_empty() {
                    shot.prompt.as_str()
                } else {
                    shot.visual_desc.as_str()
                }
            });
            let _ = writeln!(camera_seq, "Shot {shot_idx}: {desc}");
        }
        let _ = writeln!(camera_seq, "</CAMERA_{}>", cam.idx);
    }
    camera_seq.push_str("</CAMERA_SEQ>");
    let system =
        CAMERA_SYSTEM.replace("{format_instructions}", CAMERA_TREE_FORMAT);
    let user = CAMERA_USER
        .replace("{camera_count}", &cameras.len().to_string())
        .replace("{camera_seq_str}", &camera_seq);
    let raw = chat.complete_text(&system, &user)?;
    let json = extract_json_object(&raw).unwrap_or(raw.as_str());
    let parsed: ParentResp = serde_json::from_str(json).map_err(|_| {
        crate::error::VimaxError::msg("camera tree JSON missing")
    })?;
    if parsed.camera_parent_items.len() != cameras.len() {
        return Err(crate::error::VimaxError::msg(
            "camera tree length mismatch",
        ));
    }
    let valid_camera_idxs: HashSet<i32> =
        cameras.iter().map(|cam| cam.idx).collect();
    let valid_shot_idxs: HashSet<i32> =
        shots.iter().map(|shot| shot.idx).collect();
    let mut out = cameras.to_vec();
    for (cam, item) in out.iter_mut().zip(parsed.camera_parent_items) {
        let Some(item) = item else {
            continue;
        };
        let (parent_cam, parent_shot) = sanitized_parent(
            cam,
            item.parent_cam_idx,
            item.parent_shot_idx,
            &valid_camera_idxs,
            &valid_shot_idxs,
        );
        cam.parent_cam_idx = parent_cam;
        cam.parent_shot_idx = parent_shot;
        cam.reason = item.reason;
        cam.is_parent_fully_covers_child = item.is_parent_fully_covers_child;
        cam.missing_info = item.missing_info;
    }
    if let Some(first) = out.first_mut() {
        first.parent_cam_idx = None;
        first.parent_shot_idx = None;
    }
    Ok(out)
}

fn sanitized_parent(
    cam: &Camera,
    parent_cam: Option<i32>,
    parent_shot: Option<i32>,
    valid_camera_idxs: &HashSet<i32>,
    valid_shot_idxs: &HashSet<i32>,
) -> (Option<i32>, Option<i32>) {
    if parent_cam == Some(cam.idx) {
        return (None, None);
    }
    if parent_cam.is_some_and(|idx| !valid_camera_idxs.contains(&idx)) {
        return (None, None);
    }
    if parent_shot.is_some_and(|idx| !valid_shot_idxs.contains(&idx)) {
        return (parent_cam, None);
    }
    if parent_shot.is_some_and(|idx| cam.active_shot_idxs.contains(&idx)) {
        return (None, None);
    }
    (parent_cam, parent_shot)
}

fn assign_linear_parents(cameras: &mut [Camera]) {
    for index in 0..cameras.len() {
        if index == 0 {
            cameras[index].parent_cam_idx = None;
            cameras[index].parent_shot_idx = None;
            cameras[index].reason = Some("establish".into());
            continue;
        }
        cameras[index].parent_cam_idx = Some(cameras[index - 1].idx);
        cameras[index].parent_shot_idx =
            cameras[index - 1].active_shot_idxs.last().copied();
        cameras[index].reason = Some("continue coverage".into());
    }
}

/// Fix invalid parent edges that would deadlock frame generation.
pub fn sanitize_camera_tree(cameras: &mut [Camera]) {
    let mut shot_owner: HashMap<i32, i32> = HashMap::new();
    let cam_idxs: HashSet<i32> = cameras.iter().map(|cam| cam.idx).collect();
    for cam in cameras.iter() {
        for &shot in &cam.active_shot_idxs {
            shot_owner.insert(shot, cam.idx);
        }
    }
    for cam in cameras.iter_mut() {
        let mut clear_parent = cam.parent_cam_idx == Some(cam.idx);
        if let Some(parent_shot) = cam.parent_shot_idx {
            if cam.active_shot_idxs.contains(&parent_shot) {
                clear_parent = true;
            } else if let Some(&owner) = shot_owner.get(&parent_shot) {
                if owner == cam.idx {
                    clear_parent = true;
                } else {
                    cam.parent_cam_idx = Some(owner);
                }
            } else {
                clear_parent = true;
            }
        }
        if cam
            .parent_cam_idx
            .is_some_and(|idx| !cam_idxs.contains(&idx))
        {
            clear_parent = true;
        }
        if clear_parent {
            cam.parent_cam_idx = None;
            cam.parent_shot_idx = None;
        }
    }
    let parents: HashMap<i32, Option<i32>> = cameras
        .iter()
        .map(|cam| (cam.idx, cam.parent_cam_idx))
        .collect();
    let mut cyclic: HashSet<i32> = HashSet::new();
    for cam in cameras.iter() {
        let mut seen = HashSet::new();
        let mut cur = Some(cam.idx);
        while let Some(idx) = cur {
            if !seen.insert(idx) {
                cyclic.insert(idx);
                break;
            }
            cur = parents.get(&idx).copied().flatten();
        }
    }
    if !cyclic.is_empty() {
        for cam in cameras.iter_mut() {
            if cyclic.contains(&cam.idx) {
                cam.parent_cam_idx = None;
                cam.parent_shot_idx = None;
            }
        }
    }
    if let Some(first) = cameras.first_mut() {
        first.parent_cam_idx = None;
        first.parent_shot_idx = None;
    }
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    raw.get(start..=end)
}
