//! Seedance privacy-face repair. 1.7.7 retries a rejected clip after rewriting
//! flagged reference faces: vision-describe + T2I first, then img2img.

use std::path::{Path, PathBuf};

use crate::backends::{VimaxChat, VimaxImage};
use crate::error::{VimaxError, VimaxResult};

const FACE_PROMPT: &str = "Mild edit of this reference into a fictional movie character. Keep age band, gender presentation, hair silhouette, wardrobe, pose, framing, set, and lighting. Rewrite the face so it is clearly not a real-person still. cinematic film look, fictional character, movie character. No text, watermark, or logo.";
const FACE_STRONG_PROMPT: &str = "Rewrite this portrait as a clearly fictional cinematic character. Keep wardrobe, pose, and lighting. Replace photographic identity cues. cinematic film look, fictional character. No text, watermark, or logo.";

/// True when a video-model error looks like a privacy / real-face rejection.
#[must_use]
pub fn is_privacy_rejection(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("privacyinformation")
        || lower.contains("inputimagesensitivecontent")
        || lower.contains("may contain real person")
        || (lower.contains("real person") && lower.contains("sensitive"))
        || error.contains("含真人")
        || (lower.contains("400") && lower.contains("seedance"))
}

/// Parse `content[N]` from a Seedance / Flowy privacy rejection.
#[must_use]
pub fn parse_flagged_content_index(err_text: &str) -> Option<usize> {
    let lower = err_text.to_ascii_lowercase();
    for needle in ["content[", "content [", "'content[", "\"content["] {
        let mut search = lower.as_str();
        while let Some(pos) = search.find(needle) {
            let after = &search[pos + needle.len()..];
            let digits: String =
                after.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                let rest = &after[digits.len()..];
                if rest.starts_with(']') || rest.trim_start().starts_with(']') {
                    return digits.parse().ok();
                }
            }
            search = &search[pos + 1..];
        }
    }
    None
}

/// Rewrite faces on the flagged plates, then the caller retries the clip.
pub fn repair_privacy_refs(
    image: &dyn VimaxImage,
    chat: &dyn VimaxChat,
    refs: &[&Path],
    error: &str,
) -> VimaxResult<bool> {
    let mut targets: Vec<PathBuf> = Vec::new();
    if let Some(index) = parse_flagged_content_index(error) {
        // content[0] is the text prompt; images start at content[1].
        if index >= 1
            && let Some(path) = refs.get(index - 1)
        {
            targets.push((*path).to_path_buf());
        }
    }
    if targets.is_empty() {
        targets.extend(
            refs.iter()
                .map(|path| (*path).to_path_buf())
                .filter(|path| is_face_bearing_ref(path)),
        );
    }
    if targets.is_empty() {
        targets.extend(refs.iter().map(|path| (*path).to_path_buf()));
    }
    let mut rewritten = false;
    for path in targets {
        if !flowy_core::fs::is_file(&path) {
            continue;
        }
        if !looks_like_real_face(chat, &path) {
            write_marker(&path, "no_real_face");
            continue;
        }
        if sanitize_face(image, chat, &path).is_ok() {
            rewritten = true;
        }
    }
    if rewritten {
        Ok(true)
    } else {
        Err(VimaxError::msg(error.to_string()))
    }
}

/// Vision-describe then T2I without the photographic plate, with img2img fallback.
pub fn sanitize_face(
    image: &dyn VimaxImage,
    chat: &dyn VimaxChat,
    path: &Path,
) -> VimaxResult<()> {
    let raw = privacy_raw_path(path);
    if !flowy_core::fs::is_file(&raw) {
        let _ = flowy_core::fs::copy(path, &raw);
    }
    let source = if flowy_core::fs::is_file(&raw) {
        raw.as_path()
    } else {
        path
    };
    let description = chat
        .complete_vision(
            "Describe the person for a fictional film still.",
            "Describe age band, gender presentation, hair, wardrobe, pose, and lighting. Do not identify a real person.",
            &[source],
        )
        .unwrap_or_else(|_| "fictional cinematic character".into());
    let prompt = format!("{FACE_PROMPT} {description}");
    if image.generate(&prompt, &[], path).is_ok()
        && flowy_core::fs::is_file(path)
    {
        write_marker(path, "t2i");
        return Ok(());
    }
    if image.generate(&prompt, &[source], path).is_ok()
        && flowy_core::fs::is_file(path)
    {
        write_marker(path, "soft");
        return Ok(());
    }
    image.generate(FACE_STRONG_PROMPT, &[source], path)?;
    write_marker(path, "strong");
    Ok(())
}

#[must_use]
pub fn looks_like_real_face(chat: &dyn VimaxChat, path: &Path) -> bool {
    chat.complete_vision(
        "Answer yes or no.",
        "Does this image contain a real photographic human face? Reply yes or no.",
        &[path],
    )
    .is_ok_and(|reply| {
        let lower = reply.to_ascii_lowercase();
        lower.contains("yes") || reply.contains('是')
    })
}

fn is_face_bearing_ref(path: &Path) -> bool {
    let text = path.to_string_lossy().to_ascii_lowercase();
    text.contains("portrait")
        || text.contains("cameo")
        || text.contains("three_view")
        || text.contains("video_front")
}

fn privacy_raw_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("face");
    path.with_file_name(format!("{stem}.privacy_raw.png"))
}

fn write_marker(path: &Path, tier: &str) {
    let marker = path.with_extension("privacy.json");
    let _ = flowy_core::fs::write(
        marker,
        serde_json::json!({ "tier": tier }).to_string().as_bytes(),
    );
}
