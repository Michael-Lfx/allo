//! Multi-turn outbound image windowing and HTTP 400 vision downgrade helpers.

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, UserContent};

use crate::types::ContentBlock;

use super::prepare_image_content;

pub const MAX_IMAGES_PER_TURN: usize = 4;
pub const RECENT_IMAGE_USER_TURNS: usize = 3;
pub const MAX_TOTAL_LIVE_IMAGES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisionDowngradeReason {
    ModelDoesNotSupportVision,
    GatewayRejectedImageInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MultimodalWindowBudget {
    pub max_images_per_turn: usize,
    pub recent_image_turns: usize,
    pub max_total_images: usize,
}

impl Default for MultimodalWindowBudget {
    fn default() -> Self {
        Self {
            max_images_per_turn: MAX_IMAGES_PER_TURN,
            recent_image_turns: RECENT_IMAGE_USER_TURNS,
            max_total_images: MAX_TOTAL_LIVE_IMAGES,
        }
    }
}

const NON_400_MARKERS: &[&str] = &[
    "http error 401",
    "http error 403",
    "http error 404",
    "http error 429",
    "http error 5",
];
const HTTP_400_MARKERS: &[&str] = &[
    "http error 400",
    "status 400",
    "400 bad request",
    "\"status\":400",
    "\"status\": 400",
    "\"code\":400",
    "\"code\": 400",
    "invalid_request_error",
];
const IMAGE_REJECT_MARKERS: &[&str] = &[
    "image_url",
    "image input",
    "does not support image",
    "doesn't support image",
    "not support image",
    "images are not supported",
    "image is not supported",
    "does not support vision",
    "vision is not supported",
    "multimodal",
];

/// Returns `true` when `error` is an HTTP 400 rejecting multimodal image input.
#[must_use]
pub fn is_vision_unsupported_400_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    if NON_400_MARKERS.iter().any(|m| lower.contains(m))
        || !HTTP_400_MARKERS.iter().any(|m| lower.contains(m))
    {
        return false;
    }
    IMAGE_REJECT_MARKERS.iter().any(|m| lower.contains(m))
        || (lower.contains("invalid content type") && lower.contains("image"))
        || (lower.contains("invalid type: sequence")
            && lower.contains("expected a string")
            && lower.contains("content"))
}

/// Builds outbound `UserContent` for one user turn given its live image slots.
pub fn build_user_content_with_images(
    text: &str,
    images: &[&ContentBlock],
    live_slots: usize,
    supports_vision: bool,
) -> (UserContent, usize) {
    if !supports_vision || images.is_empty() {
        return (UserContent::Text(text.to_owned()), 0);
    }
    let mut live = Vec::new();
    let mut notes = Vec::new();
    for (idx, block) in images.iter().enumerate() {
        let ContentBlock::Image {
            path,
            mime_type,
            display_name,
            ..
        } = block
        else {
            continue;
        };
        if idx < live_slots {
            match prepare_image_content(path, mime_type) {
                Ok(p) => live.push(Content::Image(p.content)),
                Err(error) => {
                    tracing::warn!(
                        target: "flowy.prompt",
                        stage = "multimodal::prepare",
                        path = %path.display(),
                        display_name = %display_name,
                        %error,
                        "degrading unreadable image to text placeholder"
                    );
                    notes.push(format!(
                        "[Attached image unavailable for vision: {display_name} (path: {})]",
                        path.display()
                    ));
                }
            }
        } else {
            notes.push(format!(
                "[Earlier attached image: {display_name} (path: {})]",
                path.display()
            ));
        }
    }

    let combined = match (text.is_empty(), notes.is_empty()) {
        (_, true) => text.to_owned(),
        (true, false) => notes.join("\n"),
        (false, false) => format!("{text}\n{}", notes.join("\n")),
    };
    let live_count = live.len();
    if live_count == 0 {
        return (UserContent::Text(combined), 0);
    }
    let mut blocks = Vec::with_capacity(live_count + 1);
    if !combined.is_empty() {
        blocks.push(Content::text(combined));
    }
    blocks.extend(live);
    (UserContent::Blocks(blocks), live_count)
}

/// Enforces `budget` on materialized outbound `AgentMessage`s.
pub fn apply_multimodal_window(
    messages: &mut [AgentMessage],
    budget: MultimodalWindowBudget,
) {
    let mut rem_turns = budget.recent_image_turns;
    let mut rem_total = budget.max_total_images;

    for msg in messages.iter_mut().rev() {
        let AgentMessage::User(user) = msg else {
            continue;
        };
        let UserContent::Blocks(blocks) = &mut user.content else {
            continue;
        };
        let count = blocks
            .iter()
            .filter(|b| matches!(b, Content::Image(_)))
            .count();
        if count == 0 {
            continue;
        }
        let allowed = if rem_turns == 0 || rem_total == 0 {
            0
        } else {
            rem_turns -= 1;
            let take = count.min(budget.max_images_per_turn).min(rem_total);
            rem_total -= take;
            take
        };
        if allowed >= count {
            continue;
        }
        let mut kept = 0_usize;
        let mut out = Vec::with_capacity(blocks.len());
        for b in std::mem::take(blocks) {
            if matches!(b, Content::Image(_)) {
                if kept < allowed {
                    kept += 1;
                    out.push(b);
                } else {
                    out.push(Content::text("[Earlier attached image omitted]"));
                }
            } else {
                out.push(b);
            }
        }
        if kept == 0 {
            let text = out
                .into_iter()
                .filter_map(|b| match b {
                    Content::Text(t) => Some(t.text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            user.content = UserContent::Text(text);
        } else {
            *blocks = out;
        }
    }
}
